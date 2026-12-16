cmake_minimum_required(VERSION 3.22)

# The Gill effect plugins: Gill-EQ, Gill-Compressor, Gill-Limiter, Gill-Saturator, Gill-Delay,
# Gill-PolyChorus, Gill-Reverb, Gill-Convolver and Gill-Tune. Each is the same C++ shell around one of the Rust effects in
# crates/gill-dsp, so the plugins sound exactly like Gill Audio's built-in effects.

set(CMAKE_OSX_DEPLOYMENT_TARGET "11.0" CACHE STRING "Minimum macOS version")

if(APPLE AND NOT CMAKE_OSX_ARCHITECTURES)
    # One plugin for Apple Silicon and Intel Macs.
    set(CMAKE_OSX_ARCHITECTURES "arm64;x86_64" CACHE STRING "Target architectures" FORCE)
endif()

set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded$<$<CONFIG:Debug>:Debug>")

project(GillPlugins VERSION 0.1.0 LANGUAGES C CXX)

set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

# JUCE: a local checkout if given, otherwise the pinned release (same as Gill-Tune).
set(GILL_JUCE_DIR "" CACHE PATH "Local JUCE checkout")

if(GILL_JUCE_DIR)
    add_subdirectory("${GILL_JUCE_DIR}" JUCE)
else()
    include(FetchContent)
    FetchContent_Declare(JUCE GIT_REPOSITORY https://github.com/juce-framework/JUCE.git GIT_TAG 9.0.4 GIT_SHALLOW TRUE)
    FetchContent_MakeAvailable(JUCE)
endif()

# --- The Rust effects, as a static library ---------------------------------------------------

set(REPO_ROOT "${CMAKE_CURRENT_SOURCE_DIR}/..")
set(CARGO_TARGET_DIR "${CMAKE_BINARY_DIR}/cargo")
find_program(CARGO cargo HINTS "$ENV{HOME}/.cargo/bin" REQUIRED)
file(GLOB_RECURSE RUST_SOURCES CONFIGURE_DEPENDS
    "${REPO_ROOT}/crates/gill-dsp/src/*.rs"
    "${REPO_ROOT}/crates/gill-dsp-ffi/src/*.rs")
list(APPEND RUST_SOURCES "${REPO_ROOT}/Cargo.lock" "${REPO_ROOT}/crates/gill-dsp/Cargo.toml" "${REPO_ROOT}/crates/gill-dsp-ffi/Cargo.toml")

if(APPLE AND CMAKE_OSX_ARCHITECTURES MATCHES ";")
    # Both Mac architectures, joined into one library.
    set(GILL_DSP_LIBRARY "${CMAKE_BINARY_DIR}/libgill_dsp_ffi.a")
    add_custom_command(
        OUTPUT "${GILL_DSP_LIBRARY}"
        COMMAND "${CARGO}" build --release -p gill-dsp-ffi --target aarch64-apple-darwin --target-dir "${CARGO_TARGET_DIR}"
        COMMAND "${CARGO}" build --release -p gill-dsp-ffi --target x86_64-apple-darwin --target-dir "${CARGO_TARGET_DIR}"
        COMMAND lipo -create -output "${GILL_DSP_LIBRARY}"
            "${CARGO_TARGET_DIR}/aarch64-apple-darwin/release/libgill_dsp_ffi.a"
            "${CARGO_TARGET_DIR}/x86_64-apple-darwin/release/libgill_dsp_ffi.a"
        DEPENDS ${RUST_SOURCES}
        WORKING_DIRECTORY "${REPO_ROOT}"
        USES_TERMINAL VERBATIM)
else()
    if(WIN32)
        set(GILL_DSP_LIBRARY "${CARGO_TARGET_DIR}/release/gill_dsp_ffi.lib")
    else()
        set(GILL_DSP_LIBRARY "${CARGO_TARGET_DIR}/release/libgill_dsp_ffi.a")
    endif()

    add_custom_command(
        OUTPUT "${GILL_DSP_LIBRARY}"
        COMMAND "${CARGO}" build --release -p gill-dsp-ffi --target-dir "${CARGO_TARGET_DIR}"
        DEPENDS ${RUST_SOURCES}
        WORKING_DIRECTORY "${REPO_ROOT}"
        USES_TERMINAL VERBATIM)
endif()

add_custom_target(gill_dsp_build DEPENDS "${GILL_DSP_LIBRARY}")
add_library(gill_dsp STATIC IMPORTED GLOBAL)
set_target_properties(gill_dsp PROPERTIES
    IMPORTED_LOCATION "${GILL_DSP_LIBRARY}"
    INTERFACE_INCLUDE_DIRECTORIES "${REPO_ROOT}/crates/gill-dsp-ffi/include")
add_dependencies(gill_dsp gill_dsp_build)

# What Rust's standard library needs from the system.
if(WIN32)
    set_property(TARGET gill_dsp APPEND PROPERTY INTERFACE_LINK_LIBRARIES ws2_32 userenv ntdll bcrypt)
elseif(NOT APPLE)
    set_property(TARGET gill_dsp APPEND PROPERTY INTERFACE_LINK_LIBRARIES pthread dl m)
endif()

# --- Shared code -----------------------------------------------------------------------------

juce_add_binary_data(GillFonts
    HEADER_NAME GillFonts.h
    NAMESPACE GillFonts
    SOURCES
        fonts/IBMPlexSans-Light.ttf
        fonts/IBMPlexSans-Regular.ttf
        fonts/IBMPlexSans-Medium.ttf
        fonts/IBMPlexSans-SemiBold.ttf
        fonts/IBMPlexMono-Regular.ttf
        fonts/IBMPlexMono-Medium.ttf)
set_target_properties(GillFonts PROPERTIES POSITION_INDEPENDENT_CODE ON)

set(GILL_COMMON_SOURCES
    common/GillLookAndFeel.cpp
    common/EffectProcessor.cpp
    common/EffectView.cpp
    common/PresetBar.cpp
    common/PresetManager.cpp
    common/Presets.cpp
    effects/Views.cpp
    effects/DynamicsViews.cpp
    effects/SpaceViews.cpp
    effects/TuneView.cpp)

set(GILL_DEFINITIONS
    JUCE_WEB_BROWSER=0
    JUCE_USE_CURL=0
    JUCE_VST3_CAN_REPLACE_VST2=0
    GILL_PLUGINS_VERSION="${PROJECT_VERSION_MAJOR}.${PROJECT_VERSION_MINOR}")

if(APPLE)
    set(GILL_FORMATS VST3 AU)
else()
    set(GILL_FORMATS VST3)
endif()

option(GILL_COPY_PLUGINS "Install each plugin into the user's plugin folder after building" ${APPLE})

# name, four-letter plugin code, effect index (GILL_* in gill_dsp.h)
set(GILL_EFFECTS
    "EQ,AgEq,0" "Compressor,AgCm,1" "Limiter,AgLm,2" "Saturator,AgSt,3"
    "Delay,AgDl,4" "PolyChorus,AgCh,5" "Reverb,AgRv,6" "Convolver,AgCv,7" "Tune,Agtn,8")

foreach(effect IN LISTS GILL_EFFECTS)
    string(REPLACE "," ";" effect "${effect}")
    list(GET effect 0 name)
    list(GET effect 1 code)
    list(GET effect 2 kind)
    string(TOLOWER "${name}" lower)
    set(target "Gill_${name}")
    set(bundle "com.ag.${lower}")

    # Gill-Tune was AG-Tune, a plugin of its own: it keeps that one's bundle ID (and code).
    if(name STREQUAL "Tune")
        set(bundle "com.ag.agtune")
    endif()

    # The bundle ID and the four-letter codes are what DAWs know the plugins by: they stay as they
    # were when the plugins were called AG-*, so sessions made with those find these.
    juce_add_plugin(${target}
        COMPANY_NAME "Gill"
        BUNDLE_ID "${bundle}"
        PLUGIN_MANUFACTURER_CODE AgAu
        PLUGIN_CODE ${code}
        FORMATS ${GILL_FORMATS}
        PRODUCT_NAME "Gill-${name}"
        DESCRIPTION "Gill-${name}"
        IS_SYNTH FALSE
        NEEDS_MIDI_INPUT FALSE
        NEEDS_MIDI_OUTPUT FALSE
        IS_MIDI_EFFECT FALSE
        EDITOR_WANTS_KEYBOARD_FOCUS FALSE
        VST3_CATEGORIES Fx
        AU_MAIN_TYPE kAudioUnitType_Effect
        COPY_PLUGIN_AFTER_BUILD ${GILL_COPY_PLUGINS}
        NEEDS_WEB_BROWSER FALSE
        NEEDS_CURL FALSE)

    target_sources(${target} PRIVATE ${GILL_COMMON_SOURCES} plugin/PluginMain.cpp)
    target_include_directories(${target} PRIVATE common)
    target_compile_definitions(${target} PUBLIC ${GILL_DEFINITIONS} GILL_KIND=${kind})
    target_link_libraries(${target}
        PRIVATE GillFonts gill_dsp juce::juce_audio_utils
        PUBLIC juce::juce_recommended_config_flags juce::juce_recommended_lto_flags juce::juce_recommended_warning_flags)
endforeach()

# --- Tools: screenshots of every window, and loading a built plugin in a host ----------------

option(GILL_BUILD_TOOLS "Build the snapshot and host-check tool" ON)

if(GILL_BUILD_TOOLS)
    juce_add_console_app(GillTool PRODUCT_NAME "GillTool")
    target_sources(GillTool PRIVATE ${GILL_COMMON_SOURCES} tools/Tool.cpp)
    target_include_directories(GillTool PRIVATE common)
    target_compile_definitions(GillTool PRIVATE ${GILL_DEFINITIONS} JUCE_PLUGINHOST_VST3=1 JUCE_PLUGINHOST_AU=1 JUCE_MODAL_LOOPS_PERMITTED=1)
    target_link_libraries(GillTool
        PRIVATE GillFonts gill_dsp juce::juce_audio_utils
        PUBLIC juce::juce_recommended_config_flags juce::juce_recommended_warning_flags)
endif()
