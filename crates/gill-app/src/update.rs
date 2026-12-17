//! Updating the app from the builds published on GitHub.
//!
//! The Mac build workflow (Actions > Build) publishes each build of `main` as a GitHub Release,
//! tagged `build-<number>`, with the app zipped as `Gill-Audio-macOS.zip`. The app knows its own
//! build number (`GILL_BUILD`, set by that workflow), asks GitHub for the latest release, and when
//! it's newer downloads it, unzips it, checks its signature, and hands a small script the job of
//! putting it in place of this app once this app has quit, then opening it.
//!
//! The app never starts a build; it only reads releases that already exist.
//!
//! The repository is public, so reading its releases needs no sign-in. Should it ever go private
//! again, a GitHub token can be saved (Settings > Updates > GitHub token); it's kept in the macOS
//! Keychain (never in a file or in the repository) and sent to GitHub only.
//!
//! The network work is done by `curl` (part of macOS) on a background thread, so the app needs no
//! HTTP library and the UI never waits.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};

pub const REPO: &str = "agill510/gill-audio";
pub const ASSET: &str = "Gill-Audio-macOS.zip";
const TAG_PREFIX: &str = "build-";
const KEYCHAIN_SERVICE: &str = "Gill Audio GitHub token";
const KEYCHAIN_ACCOUNT: &str = "gill-audio";

/// This app's build number: set by the Mac build workflow. None for a build made any other way
/// (scripts/install-mac.sh, cargo run).
pub fn this_build() -> Option<u32> {
    option_env!("GILL_BUILD").and_then(|b| b.trim().parse().ok())
}

/// A published build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub build: u32,
    /// What changed: the release's notes.
    pub notes: String,
    /// The API address of the zipped app (works for public and private repositories alike).
    pub asset_url: String,
}

/// Reads GitHub's answer for the latest release.
pub fn parse_release(json: &str) -> Result<Release, String> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|e| format!("GitHub's answer wasn't readable ({e})"))?;
    let tag = value["tag_name"].as_str().ok_or("GitHub's answer has no release tag")?;
    let build = tag
        .strip_prefix(TAG_PREFIX)
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| format!("the latest release, {tag}, isn't a Gill Audio build"))?;
    let asset_url = value["assets"]
        .as_array()
        .and_then(|assets| assets.iter().find(|a| a["name"].as_str() == Some(ASSET)))
        .and_then(|a| a["url"].as_str())
        .ok_or_else(|| format!("build {build} has no {ASSET}"))?
        .to_owned();
    let notes = value["body"].as_str().unwrap_or_default().trim().to_owned();

    Ok(Release { build, notes, asset_url })
}

/// Whether a release should replace this build. A build without a number (made on the Mac
/// itself) takes any published build.
pub fn is_newer(release: &Release, this_build: Option<u32>) -> bool {
    this_build.is_none_or(|current| release.build > current)
}

/// The .app bundle this program runs from (`…/Gill Audio.app/Contents/MacOS/Gill Audio`), if any.
pub fn bundle_of(exe: &Path) -> Option<PathBuf> {
    let macos = exe.parent()?;
    let contents = macos.parent()?;
    let bundle = contents.parent()?;
    let is_bundle = macos.file_name()? == "MacOS" && contents.file_name()? == "Contents" && bundle.extension().is_some_and(|e| e == "app");

    is_bundle.then(|| bundle.to_path_buf())
}

/// Waits for the old app to quit, puts the new one in its place (putting the old one back if
/// that fails), and opens it. Arguments: the old app's process id, the new app, where it goes.
/// `GILL_OPEN` replaces `open` (for tests).
pub const SWAP_SCRIPT: &str = r#"#!/bin/bash
pid="$1"; new="$2"; dest="$3"
for _ in $(seq 1 600); do
    kill -0 "$pid" 2>/dev/null || break
    sleep 0.1
done
old="$dest.previous"
rm -rf "$old"
if [[ -e "$dest" ]] && ! mv "$dest" "$old"; then
    exit 1
fi
if mv "$new" "$dest"; then
    rm -rf "$old"
else
    rm -rf "$dest"
    [[ -e "$old" ]] && mv "$old" "$dest"
fi
${GILL_OPEN:-open} "$dest"
"#;

// ---------------------------------------------------------------------------------------------
// GitHub, through curl

/// Fetches `url` into `out` with GitHub's headers; returns the HTTP status. The headers go to
/// curl on its input, so the token never shows in the list of running programs.
fn fetch(url: &str, accept: &str, token: Option<&str>, out: &Path) -> Result<u16, String> {
    let mut headers = format!("Accept: {accept}\nX-GitHub-Api-Version: 2022-11-28\nUser-Agent: Gill-Audio-updater\n");

    if let Some(token) = token {
        headers.push_str(&format!("Authorization: Bearer {token}\n"));
    }

    let mut child = Command::new("curl")
        .args(["--silent", "--show-error", "--location", "--max-time", "600", "--header", "@-", "--write-out", "%{http_code}", "--output"])
        .arg(out)
        .arg(url)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("couldn't run curl ({e})"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(headers.as_bytes()).map_err(|e| e.to_string())?;
    }

    let output = child.wait_with_output().map_err(|e| e.to_string())?;

    if !output.status.success() {
        let error = String::from_utf8_lossy(&output.stderr);
        return Err(format!("no connection to GitHub ({})", error.trim()));
    }

    String::from_utf8_lossy(&output.stdout).trim().parse().map_err(|_| "GitHub didn't answer".to_owned())
}

fn explain_status(status: u16, token: bool) -> String {
    match status {
        401 => "GitHub refused the token: it may have expired. Save a new one below.".into(),
        403 | 429 => "GitHub says to wait a little before asking again.".into(),
        404 if !token => "No builds published yet.".into(),
        404 => "No builds found: none published yet, or the token can't read the repository.".into(),
        _ => format!("GitHub answered with an error ({status})."),
    }
}

/// Asks GitHub for the latest published build.
fn latest(token: Option<&str>, work: &Path) -> Result<Release, String> {
    let out = work.join("latest.json");
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let status = fetch(&url, "application/vnd.github+json", token, &out)?;
    let body = std::fs::read_to_string(&out).unwrap_or_default();

    if status != 200 {
        return Err(explain_status(status, token.is_some()));
    }

    parse_release(&body)
}

/// Downloads and unzips a build, and checks it's a whole, signed app. Returns the new app.
fn download(release: &Release, token: Option<&str>, work: &Path) -> Result<PathBuf, String> {
    let zip = work.join(ASSET);
    let status = fetch(&release.asset_url, "application/octet-stream", token, &zip)?;

    if status != 200 {
        return Err(explain_status(status, token.is_some()));
    }

    let unzipped = work.join("unzipped");
    let _ = std::fs::remove_dir_all(&unzipped);
    run("ditto", &["-x", "-k", path_str(&zip)?, path_str(&unzipped)?]).map_err(|e| format!("couldn't unzip the build ({e})"))?;

    let app = unzipped.join("Gill Audio.app");

    if !app.join("Contents/MacOS/Gill Audio").is_file() {
        return Err("the download doesn't hold Gill Audio.app".into());
    }

    run("codesign", &["--verify", "--deep", path_str(&app)?]).map_err(|e| format!("the downloaded app is damaged ({e})"))?;
    Ok(app)
}

fn path_str(path: &Path) -> Result<&str, String> {
    path.to_str().ok_or_else(|| format!("unusual folder name: {}", path.display()))
}

fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let output = Command::new(program).args(args).output().map_err(|e| e.to_string())?;

    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

/// Where downloads go while an update is being prepared.
fn work_folder() -> Result<PathBuf, String> {
    let folder = std::env::temp_dir().join("gill-audio-update");
    std::fs::create_dir_all(&folder).map_err(|e| format!("couldn't make a folder for the download ({e})"))?;
    Ok(folder)
}

// ---------------------------------------------------------------------------------------------
// The token, in the Keychain

pub fn load_token() -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }

    run("security", &["find-generic-password", "-s", KEYCHAIN_SERVICE, "-a", KEYCHAIN_ACCOUNT, "-w"])
        .ok()
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
}

/// Saves the token in the Keychain. The command goes to `security` on its input, so the token
/// never shows in the list of running programs.
pub fn save_token(token: &str) -> Result<(), String> {
    let token = token.trim();

    if !cfg!(target_os = "macos") {
        return Err("the Keychain is on macOS only".into());
    }

    if token.is_empty() || token.contains(['"', '\\', '\n', ' ']) {
        return Err("that doesn't look like a GitHub token".into());
    }

    let mut child = Command::new("security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;

    if let Some(mut stdin) = child.stdin.take() {
        let line = format!("add-generic-password -U -s \"{KEYCHAIN_SERVICE}\" -a \"{KEYCHAIN_ACCOUNT}\" -w \"{token}\"\n");
        stdin.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    }

    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    let error = String::from_utf8_lossy(&output.stderr);

    if output.status.success() && error.trim().is_empty() { Ok(()) } else { Err(format!("the Keychain refused it ({})", error.trim())) }
}

pub fn forget_token() {
    if cfg!(target_os = "macos") {
        let _ = run("security", &["delete-generic-password", "-s", KEYCHAIN_SERVICE, "-a", KEYCHAIN_ACCOUNT]);
    }
}

// ---------------------------------------------------------------------------------------------
// The state the UI shows

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Checking,
    UpToDate(u32),
    Available(Release),
    Downloading(Release),
    /// Downloaded and checked: restarting puts it in place.
    Ready(Release, PathBuf),
    Failed(String),
}

enum Done {
    Checked(Result<Release, String>),
    Downloaded(Release, Result<PathBuf, String>),
}

pub struct Updater {
    pub state: State,
    /// A token is saved in the Keychain.
    pub has_token: bool,
    /// What's typed in the token field.
    pub token_field: String,
    /// The check made at launch: a failure then (offline, say) isn't worth a message.
    quiet: bool,
    tx: Sender<Done>,
    rx: Receiver<Done>,
}

impl Updater {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Self { state: State::Idle, has_token: load_token().is_some(), token_field: String::new(), quiet: false, tx, rx }
    }

    /// Whether this app can replace itself: a Mac app bundle.
    pub fn supported() -> Option<PathBuf> {
        if !cfg!(target_os = "macos") {
            return None;
        }

        std::env::current_exe().ok().as_deref().and_then(bundle_of)
    }

    pub fn busy(&self) -> bool {
        matches!(self.state, State::Checking | State::Downloading(_))
    }

    /// Asks GitHub for the latest build, on a background thread. Quiet: at launch.
    pub fn check(&mut self, ctx: &eframe::egui::Context, quiet: bool) {
        if self.busy() {
            return;
        }

        self.quiet = quiet;
        self.state = State::Checking;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let token = load_token();
            let result = work_folder().and_then(|work| latest(token.as_deref(), &work));
            let _ = tx.send(Done::Checked(result));
            ctx.request_repaint();
        });
    }

    pub fn download(&mut self, ctx: &eframe::egui::Context) {
        let State::Available(release) = self.state.clone() else {
            return;
        };

        self.state = State::Downloading(release.clone());
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let token = load_token();
            let result = work_folder().and_then(|work| download(&release, token.as_deref(), &work));
            let _ = tx.send(Done::Downloaded(release, result));
            ctx.request_repaint();
        });
    }

    /// Takes in what the background thread finished. Returns a message for the status bar.
    pub fn poll(&mut self) -> Option<String> {
        let done = self.rx.try_recv().ok()?;
        let quiet = std::mem::take(&mut self.quiet);

        match done {
            Done::Checked(Ok(release)) if is_newer(&release, this_build()) => {
                let message = format!("Gill Audio build {} is out: Settings > Updates", release.build);
                self.state = State::Available(release);
                Some(message)
            }
            Done::Checked(Ok(release)) => {
                self.state = State::UpToDate(release.build);
                None
            }
            Done::Checked(Err(e)) => {
                self.state = if quiet { State::Idle } else { State::Failed(e) };
                None
            }
            Done::Downloaded(release, Ok(app)) => {
                self.state = State::Ready(release, app);
                Some("Update downloaded: restart to use it".into())
            }
            Done::Downloaded(_, Err(e)) => {
                self.state = State::Failed(e);
                None
            }
        }
    }

    /// Starts the script that swaps the app in once this one quits. Then the app must quit.
    pub fn launch_swap(&self) -> Result<(), String> {
        let State::Ready(_, new_app) = &self.state else {
            return Err("no update downloaded".into());
        };

        let dest = Self::supported().ok_or("this isn't the Mac app")?;
        let script = work_folder()?.join("swap.sh");
        std::fs::write(&script, SWAP_SCRIPT).map_err(|e| e.to_string())?;

        Command::new("/bin/bash")
            .arg(&script)
            .arg(std::process::id().to_string())
            .arg(new_app)
            .arg(&dest)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("couldn't start the update ({e})"))?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release_json(tag: &str, assets: &str) -> String {
        format!(r#"{{"tag_name": "{tag}", "body": "Trackpad scroll fix\n", "assets": [{assets}]}}"#)
    }

    const ZIP: &str = r#"{"name": "Gill-Audio-macOS.zip", "url": "https://api.github.com/repos/agill510/gill-audio/releases/assets/7", "browser_download_url": "https://github.com/x"}"#;

    #[test]
    fn reads_a_release() {
        let release = parse_release(&release_json("build-12", ZIP)).unwrap();
        assert_eq!(release.build, 12);
        assert_eq!(release.notes, "Trackpad scroll fix");
        assert_eq!(release.asset_url, "https://api.github.com/repos/agill510/gill-audio/releases/assets/7");
    }

    #[test]
    fn refuses_releases_that_arent_builds() {
        assert!(parse_release(&release_json("v1.0", ZIP)).is_err());
        assert!(parse_release(&release_json("build-3", r#"{"name": "other.zip", "url": "u"}"#)).is_err());
        assert!(parse_release("not json").is_err());
    }

    #[test]
    fn only_newer_builds_are_offered() {
        let release = Release { build: 5, notes: String::new(), asset_url: String::new() };
        assert!(is_newer(&release, Some(4)));
        assert!(!is_newer(&release, Some(5)));
        assert!(!is_newer(&release, Some(6)));
        assert!(is_newer(&release, None));
    }

    #[test]
    fn finds_the_app_bundle() {
        let exe = Path::new("/Applications/Gill Audio.app/Contents/MacOS/Gill Audio");
        assert_eq!(bundle_of(exe), Some(PathBuf::from("/Applications/Gill Audio.app")));
        assert_eq!(bundle_of(Path::new("/home/me/target/release/gill-audio")), None);
    }

    /// The swap script, run for real: waits for the process, replaces the app, opens it.
    #[test]
    fn swap_script_replaces_the_app() {
        let dir = std::env::temp_dir().join(format!("gill-swap-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dest = dir.join("Applications/Gill Audio.app");
        let new = dir.join("download/Gill Audio.app");
        std::fs::create_dir_all(&dest).unwrap();
        std::fs::create_dir_all(&new).unwrap();
        std::fs::write(dest.join("version"), "old").unwrap();
        std::fs::write(new.join("version"), "new").unwrap();
        let script = dir.join("swap.sh");
        std::fs::write(&script, SWAP_SCRIPT).unwrap();
        let opened = dir.join("opened");

        // Stands in for the old app: the script must wait for it to end.
        let mut app = Command::new("sleep").arg("0.5").spawn().unwrap();
        let pid = app.id();
        let waiter = std::thread::spawn(move || app.wait());
        let status = Command::new("/bin/bash")
            .arg(&script)
            .arg(pid.to_string())
            .arg(&new)
            .arg(&dest)
            .env("GILL_OPEN", format!("touch {}", opened.display()))
            .status()
            .unwrap();
        waiter.join().unwrap().unwrap();

        assert!(status.success());
        assert_eq!(std::fs::read_to_string(dest.join("version")).unwrap(), "new");
        assert!(!new.exists());
        assert!(!dir.join("Applications/Gill Audio.app.previous").exists());
        assert!(opened.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
