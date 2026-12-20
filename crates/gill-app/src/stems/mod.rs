//! Import Stems: sessions built from stem folders exported from FL Studio (a Wet and a Dry
//! version of each playlist track, and a stems.json beside them).
//!
//! The steps stand apart so each can be tested alone: [`scan::scan`] finds projects and reads
//! headers only, [`wav::read_header`] and [`wav::decode`] read the files, and
//! [`import::build_project`] makes the tracks and clips.

pub mod import;
pub mod scan;
pub mod wav;
