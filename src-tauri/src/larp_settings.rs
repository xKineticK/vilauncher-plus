//! larp's own game settings for a project: the file `<data>\7952987A\settings.ini`, which larp
//! writes with every option at `default` the first time the game runs and reads at each start.
//! Its `[picture]` options are the ones larp read the effect of in the game's code (and larp's
//! own); its `[untested]` ones are the game's quality settings larp passes on without knowing
//! what each changes.
//!
//! The options and the file's rules are larp's (larpcity/larp, GPL-3.0-or-later:
//! `crates/larp-game/src/settings.rs`, `crates/larp-hle/src/settings/file.rs`): `key = value`
//! lines under `[section]` headers, `;` or `#` comments, a key's last line wins, a renamed
//! option's old key still counts. Changing one value rewrites only that value's line, keeping
//! its inline comment; every other byte of the file stays as it was. The editor itself is
//! adapted from Ignition (zro-zro-zro-zro/Ignition, MIT: `LarpSettings.cs`,
//! `MainForm.Graphics.cs`).
//!
//! larp's own menu over the game (F10) saves the file as it read it at start, so a change made
//! here while the game runs would be lost: the launcher refuses then.
//!
//! Left out: `frame_rate` (the launcher always sets `LARP_FRAME_RATE`, which wins over the
//! file), `sync_interval` (larp says it only counts while there is no frame rate cap, and the
//! launcher always sets one) and `language` (larp's menu language, not a graphics setting).

use serde::Serialize;
use std::path::Path;

/// The file, inside the data folder larp is given (`LARP_DATA_DIR`).
pub(crate) const FILE: &str = "7952987A/settings.ini";

/// The value that leaves the game's own (larp's own, for larp's options).
pub(crate) const DEFAULT: &str = "default";

/// The file's section an option is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Section {
    Picture,
    Untested,
}

impl Section {
    fn header(self) -> &'static str {
        match self {
            Section::Picture => "[picture]",
            Section::Untested => "[untested]",
        }
    }
}

/// One option: its key in the file and the values larp offers (besides `default`).
pub(crate) struct Setting {
    pub key: &'static str,
    pub section: Section,
    pub choices: &'static [&'static str],
}

const SWITCH: &[&str] = &["off", "on"];
const QUALITY: &[&str] = &["low", "medium", "high", "ultra"];
const DISTANCE: &[&str] = &["0.25", "0.5", "0.75", "1", "1.5", "2", "4"];

const fn picture(key: &'static str, choices: &'static [&'static str]) -> Setting {
    Setting {
        key,
        section: Section::Picture,
        choices,
    }
}

const fn untested(key: &'static str, choices: &'static [&'static str]) -> Setting {
    Setting {
        key,
        section: Section::Untested,
        choices,
    }
}

/// Every option shown, in larp's order (its `SETTINGS`).
pub(crate) const SETTINGS: &[Setting] = &[
    picture(
        "resolution",
        &[
            "3840x2160",
            "5120x1440",
            "3440x1440",
            "2560x1440",
            "1920x1080",
            "1664x936",
            "1280x720",
        ],
    ),
    picture("upscaler", &["off", "dlss", "fsr", "dittosr"]),
    picture(
        "upscaler_mode",
        &[
            "native",
            "ultra quality",
            "quality",
            "balanced",
            "performance",
            "ultra performance",
        ],
    ),
    picture(
        "upscaler_sharpening",
        &[
            "off", "0.1", "0.2", "0.3", "0.4", "0.5", "0.6", "0.7", "0.8", "0.9", "1",
        ],
    ),
    picture("hud_placement", &["centered", "screen edges"]),
    picture("hud_scale", &["50%", "75%", "100%", "125%", "150%"]),
    picture(
        "exposure",
        &[
            "-2.0", "-1.5", "-1.0", "-0.75", "-0.5", "-0.25", "0.0", "+0.25", "+0.5", "+0.75",
            "+1.0", "+1.5", "+2.0",
        ],
    ),
    picture("frame_generation", &["off", "2x", "3x", "4x", "5x", "6x"]),
    picture("frame_generator", &["dlss", "fsr", "mvfg", "ditto"]),
    picture("reflex", &["off", "on", "boost"]),
    picture("texture_detail", &["full", "1 level down", "2 levels down"]),
    picture("nvapi_cvv", SWITCH),
    picture("first_person", SWITCH),
    picture(
        "scaling_mode",
        &[
            "1/1", "1/2", "2/3", "3/4", "4/5", "5/6", "7/8", "9/10", "11/12", "14/15", "29/30",
        ],
    ),
    picture("taa", &["0", "1", "2"]),
    picture("motion_blur", SWITCH),
    picture("motion_blur_limit", &["4", "8", "12", "16", "24", "32"]),
    picture(
        "motion_blur_scale",
        &["0.25", "0.5", "0.75", "1", "1.5", "2"],
    ),
    picture(
        "gamma",
        &[
            "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15",
            "16", "17", "18", "19", "20", "21", "22", "23", "24", "25", "26", "27", "28", "29",
            "30",
        ],
    ),
    untested("desired_fps", &["30", "40", "60"]),
    untested("directional_shadow_quality", QUALITY),
    untested("global_illumination_quality", QUALITY),
    untested("graphics_quality_preset", &["0", "1", "2", "3"]),
    untested("lighting_quality", QUALITY),
    untested("local_shadow_quality", QUALITY),
    untested("mirror_quality", QUALITY),
    untested("particle_quality", QUALITY),
    untested("reflection_quality", QUALITY),
    untested("subsurface_scatter_quality", QUALITY),
    untested("tessellation", QUALITY),
    untested("texture_quality", QUALITY),
    untested("volumetrics_quality", QUALITY),
    untested("water_quality", QUALITY),
    untested("async_compute_enabled", SWITCH),
    untested("alpha_transmission", QUALITY),
    untested("bvh_quality", QUALITY),
    untested("damage_models_enabled", SWITCH),
    untested("decal_quality", QUALITY),
    untested("decoration_texture_shift", &["0", "1", "2", "3"]),
    untested("deepsurface_quality", QUALITY),
    untested(
        "directional_screen_space_shadow_quality",
        &["0", "1", "2", "3"],
    ),
    untested("fur_display_quality", QUALITY),
    untested("grass_lod", DISTANCE),
    untested("hair_gpu_memory_budget", QUALITY),
    untested("hair_simulation_quality", QUALITY),
    untested("object_detail_distance", DISTANCE),
    untested("texture_distance_all", DISTANCE),
    untested(
        "texture_distance_high_mat",
        &["0.0625", "0.125", "0.1875", "0.25", "0.375", "0.5", "1"],
    ),
    untested(
        "texture_distance_medium_mat",
        &["0.125", "0.25", "0.375", "0.5", "0.75", "1", "2"],
    ),
    untested("texture_distance_low_mat", DISTANCE),
    untested("texture_distance_buildings", DISTANCE),
    untested("texture_distance_objects", DISTANCE),
    untested("texture_distance_hd_models", DISTANCE),
    untested("texture_distance_lone_hd", DISTANCE),
    untested(
        "texture_distance_distant",
        &["0.5", "1", "1.5", "2", "3", "4", "8"],
    ),
    untested(
        "texture_distance_far_1",
        &["1", "2", "3", "4", "6", "8", "16"],
    ),
    untested(
        "texture_distance_far_2",
        &["2", "4", "6", "8", "12", "16", "32"],
    ),
    untested(
        "texture_distance_far_3",
        &["4", "8", "12", "16", "24", "32", "64"],
    ),
    untested(
        "texture_distance_far_4",
        &["8", "16", "24", "32", "48", "64", "128"],
    ),
    untested("small_cull_threshold", &["0", "0.5", "1", "2", "4"]),
    untested(
        "texture_upgrades_a_frame",
        &["1", "2", "5", "10", "20", "40"],
    ),
    untested("texture_streaming_quality", QUALITY),
    untested(
        "lens_flares_screen_res_div_exponent",
        &["0", "1", "2", "3", "4"],
    ),
    untested("people_texture_limit", QUALITY),
    untested("people_props_texture_limit", QUALITY),
    untested("pom_quality", QUALITY),
    untested("rt_directional_shadows", QUALITY),
    untested("rt_local_shadows", QUALITY),
    untested("rt_lod_light_shadows", SWITCH),
    untested("rt_dynamic_shadows", SWITCH),
    untested("shadow_alpha_shadow_quality", QUALITY),
    untested("shadow_alpha_tinted_shadows", SWITCH),
    untested("shadow_grass_shadows", QUALITY),
    untested("shadow_long_shadows", SWITCH),
    untested("shadow_particle_shadows", SWITCH),
    untested("shadow_soft_shadows", QUALITY),
    untested(
        "sharpen_intensity",
        &["0", "0.25", "0.5", "0.75", "1", "1.25", "1.5", "2"],
    ),
    untested("ssro_sample_count", &["1", "2", "4", "8"]),
    untested("transfer_queues_enabled", SWITCH),
    untested("tree_quality", QUALITY),
    untested("tree_tessellation_enabled", SWITCH),
    untested("imposter_quality", QUALITY),
    untested("vehicle_lod_bias", &["-1", "-0.5", "0", "0.5", "1"]),
    untested("vehicle_texture_limit", QUALITY),
    untested("vehicle_hd_count", &["0", "1", "2", "3", "4", "6", "8"]),
    untested("volumetrics_lighting_quality", QUALITY),
    untested("volumetrics_raymarch_resolution_unclamped", SWITCH),
    untested("water_lighting_quality", QUALITY),
    untested("water_reflection_res_x", &["256", "512", "1024", "2048"]),
    untested("water_reflection_res_y", &["128", "256", "512", "1024"]),
    untested("water_reflection_ssr", SWITCH),
    untested("water_simulation_quality", QUALITY),
    untested("water_surface_wave_sim_quality", QUALITY),
    untested("water_tessellation_quality", QUALITY),
    untested("weapon_texture_limit", QUALITY),
    untested("world_height_shadow_quality", &["0", "1", "2", "3"]),
    untested("map_msaa", SWITCH),
    untested("vrs_enabled", SWITCH),
    untested("timecycle_quality", QUALITY),
    untested("texture_level_bias", &["-2", "-1", "-0.5", "0", "0.5", "1"]),
];

/// Keys larp renamed (old, current): a file made by an older larp still has the old one, and
/// larp reads it as the current one (its `RENAMED_KEYS`).
const RENAMED_KEYS: &[(&str, &str)] = &[
    ("lod_scale", "object_detail_distance"),
    ("tex_lod_scale_global", "texture_distance_all"),
    ("tex_lod_scale_mat_high", "texture_distance_high_mat"),
    ("tex_lod_scale_mat_med", "texture_distance_medium_mat"),
    ("tex_lod_scale_mat_low", "texture_distance_low_mat"),
    ("tex_lod_scale_buildings", "texture_distance_buildings"),
    ("tex_lod_scale_objects", "texture_distance_objects"),
    ("tex_lod_scale_hd", "texture_distance_hd_models"),
    ("tex_lod_scale_orphan_hd", "texture_distance_lone_hd"),
    ("tex_lod_scale_lod", "texture_distance_distant"),
    ("tex_lod_scale_slod1", "texture_distance_far_1"),
    ("tex_lod_scale_slod2", "texture_distance_far_2"),
    ("tex_lod_scale_slod3", "texture_distance_far_3"),
    ("tex_lod_scale_slod4", "texture_distance_far_4"),
    ("max_tex_upgrades_per_frame", "texture_upgrades_a_frame"),
    ("decoration_resolution_shift", "decoration_texture_shift"),
    ("manual_mip_bias", "texture_level_bias"),
    ("ped_max_texture_quality", "people_texture_limit"),
    ("ped_prop_max_texture_quality", "people_props_texture_limit"),
    ("vehicle_max_texture_quality", "vehicle_texture_limit"),
    ("weapon_max_texture_quality", "weapon_texture_limit"),
];

/// The option a key of the file stands for: itself, or the current name of an old key.
fn current_key(key: &str) -> &str {
    RENAMED_KEYS
        .iter()
        .find(|(old, _)| *old == key)
        .map_or(key, |(_, new)| new)
}

/// A line's key and value, as larp reads them: a `key = value` line, both trimmed, the value
/// without an inline `;` or `#` comment.
fn entry(line: &str) -> Option<(&str, &str)> {
    let t = line.trim_start_matches('\u{FEFF}').trim();
    if t.is_empty() || t.starts_with([';', '#', '[']) {
        return None;
    }
    let (key, value) = t.split_once('=')?;
    let value = value.split([';', '#']).next().unwrap_or("");
    Some((key.trim(), value.trim()))
}

/// A `key = value` line's inline comment, from its `;` or `#` on, trailing spaces left out.
fn inline_comment(line: &str) -> Option<&str> {
    let (_, value) = line.split_once('=')?;
    let at = value.find([';', '#'])?;
    Some(value[at..].trim_end())
}

/// The file's lines, each with its own line ending (none on a last line without one).
fn lines(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// A line without its line ending, and the ending.
fn split_end(line: &str) -> (&str, &str) {
    let body = line.trim_end_matches(['\r', '\n']);
    (body, &line[body.len()..])
}

/// The value the file gives an option: its key's last line (under its old name too), else
/// `default`.
pub(crate) fn current(text: &str, key: &str) -> String {
    lines(text)
        .iter()
        .rev()
        .filter_map(|line| entry(split_end(line).0))
        .find(|(k, _)| current_key(k) == key)
        .map_or_else(|| DEFAULT.to_owned(), |(_, v)| v.to_owned())
}

/// The file with `key = value` in place of the key's last line (keeping that line's inline
/// comment and line ending); a key the file lacks goes after the last entry of its section, a
/// section it lacks at the end. Every other line stays byte for byte.
pub(crate) fn set(text: &str, key: &str, value: &str, section: Section) -> String {
    let mut out: Vec<String> = lines(text).into_iter().map(str::to_owned).collect();
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let fresh = format!("{key} = {value}");
    if let Some(i) = out
        .iter()
        .rposition(|l| entry(split_end(l).0).is_some_and(|(k, _)| current_key(k) == key))
    {
        let (body, end) = split_end(&out[i]);
        let bom = if body.starts_with('\u{FEFF}') {
            "\u{FEFF}"
        } else {
            ""
        };
        let line = match inline_comment(body) {
            Some(comment) => format!("{bom}{fresh} {comment}{end}"),
            None => format!("{bom}{fresh}{end}"),
        };
        out[i] = line;
        return out.concat();
    }
    // The last line gets an ending before anything goes after it.
    let ended = |out: &mut Vec<String>, i: usize| {
        if !out[i].ends_with('\n') {
            out[i].push_str(newline);
        }
    };
    let header = out.iter().position(|l| {
        split_end(l)
            .0
            .trim_start_matches('\u{FEFF}')
            .trim()
            .eq(section.header())
    });
    match header {
        Some(start) => {
            let end = out[start + 1..]
                .iter()
                .position(|l| split_end(l).0.trim().starts_with('['))
                .map_or(out.len(), |n| start + 1 + n);
            let after = (start + 1..end)
                .rev()
                .find(|&i| entry(split_end(&out[i]).0).is_some())
                .unwrap_or(start);
            ended(&mut out, after);
            out.insert(after + 1, format!("{fresh}{newline}"));
        }
        None => {
            if let Some(last) = out.len().checked_sub(1) {
                ended(&mut out, last);
                out.push(newline.to_owned());
            }
            out.push(format!("{}{newline}", section.header()));
            out.push(format!("{fresh}{newline}"));
        }
    }
    out.concat()
}

/// One option as the window shows it.
#[derive(Debug, Serialize)]
pub(crate) struct OptionView {
    pub key: &'static str,
    pub section: Section,
    /// The values offered, without `default`; a value the file has that larp doesn't offer
    /// (a hand-edited one) is added at the end, so it shows.
    pub choices: Vec<String>,
    /// The file's value, `default` when it has none.
    pub value: String,
}

/// larp's settings for a project, as the window shows them.
#[derive(Debug, Serialize)]
pub(crate) struct View {
    /// Whether the file exists: larp writes it at the game's first start.
    pub exists: bool,
    /// Whether the project's game runs (nothing can be changed then).
    pub running: bool,
    pub options: Vec<OptionView>,
}

/// The option a key names.
pub(crate) fn setting(key: &str) -> Option<&'static Setting> {
    SETTINGS.iter().find(|s| s.key == key)
}

/// The view of `text` (None: no file yet).
pub(crate) fn view(text: Option<&str>, running: bool) -> View {
    let options = SETTINGS
        .iter()
        .map(|s| {
            let value = text.map_or_else(|| DEFAULT.to_owned(), |text| current(text, s.key));
            let mut choices: Vec<String> = s.choices.iter().map(|c| (*c).to_owned()).collect();
            let known = value.eq_ignore_ascii_case(DEFAULT)
                || s.choices.iter().any(|c| c.eq_ignore_ascii_case(&value));
            if !known && !value.is_empty() {
                choices.push(value.clone());
            }
            OptionView {
                key: s.key,
                section: s.section,
                choices,
                value,
            }
        })
        .collect();
    View {
        exists: text.is_some(),
        running,
        options,
    }
}

/// Why a change is refused.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    UnknownKey,
    UnknownValue,
}

/// `text` with one option changed, after checking the option and its value: `default`, a
/// value larp offers, or the value the file already has.
pub(crate) fn change(text: &str, key: &str, value: &str) -> Result<String, Refused> {
    let s = setting(key).ok_or(Refused::UnknownKey)?;
    let value = value.trim();
    let offered = value == DEFAULT || s.choices.contains(&value);
    if !offered && current(text, key) != value {
        return Err(Refused::UnknownValue);
    }
    Ok(set(text, key, value, s.section))
}

/// Writes `text` to `path` through a file beside it, so a failed write leaves the old file.
pub(crate) fn write(path: &Path, text: &str) -> std::io::Result<()> {
    let part = path.with_extension("ini.part");
    std::fs::write(&part, text)?;
    std::fs::rename(&part, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
    })
}

/// What the launcher knows of the PC for [`recommended`] (VILauncher Plus).
pub(crate) struct Pc {
    /// The main card's maker: `amd`, `nvidia` or `intel`.
    pub vendor: Option<&'static str>,
    /// The main card's name, as Windows gives it ("NVIDIA GeForce RTX 4080").
    pub gpu_name: Option<String>,
    pub vram_gb: Option<f64>,
    /// The main display's size in real pixels.
    pub screen: Option<(u32, u32)>,
}

/// The least video memory frame generation is turned on with: below it the generated
/// pictures and their buffers crowd out the world's textures.
const FRAME_GENERATION_GB: f64 = 12.0;

/// The values a first start of a larp build begins with on this PC (VILauncher Plus): the
/// display's own size when larp offers it, the upscaler the card makes (AMD's FSR, NVIDIA's
/// DLSS), and frame generation at 2x on a card with room for it: FSR's on AMD, DLSS's on an
/// NVIDIA GeForce RTX 40 or newer (older RTX cards have no DLSS frame generation). Every other
/// option stays at larp's default.
pub(crate) fn recommended(pc: &Pc) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if let Some((width, height)) = pc.screen {
        let size = format!("{width}x{height}");
        if setting("resolution").is_some_and(|s| s.choices.contains(&size.as_str())) {
            out.push(("resolution", size));
        }
    }
    match pc.vendor {
        Some("amd") => {
            out.push(("upscaler", "fsr".to_owned()));
            if pc.vram_gb.is_some_and(|gb| gb >= FRAME_GENERATION_GB) {
                out.push(("frame_generation", "2x".to_owned()));
                out.push(("frame_generator", "fsr".to_owned()));
            }
        }
        Some("nvidia") => {
            out.push(("upscaler", "dlss".to_owned()));
            let room = pc.vram_gb.is_some_and(|gb| gb >= FRAME_GENERATION_GB);
            if room
                && pc
                    .gpu_name
                    .as_deref()
                    .is_some_and(has_dlss_frame_generation)
            {
                out.push(("frame_generation", "2x".to_owned()));
                out.push(("frame_generator", "dlss".to_owned()));
            }
        }
        _ => {}
    }
    out
}

/// Whether an NVIDIA card's name is a GeForce RTX 40 series or newer (`RTX 4080`, `RTX 5070 Ti`,
/// `RTX 4090 Laptop GPU`), the cards DLSS frame generation runs on.
fn has_dlss_frame_generation(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    let Some(at) = upper.find("RTX") else {
        return false;
    };
    let digits: String = upper[at + 3..]
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.len() == 4 && digits[..2].parse::<u32>().is_ok_and(|series| series >= 40)
}

/// The file a first start begins with: [`recommended`]'s values, nothing when there are none.
/// larp keeps the keys it is given and fills in every other one at their defaults.
pub(crate) fn first_file(pc: &Pc) -> Option<String> {
    let values = recommended(pc);
    if values.is_empty() {
        return None;
    }
    let mut text = String::from(
        "; Written by VILauncher Plus with the values it recommends for this PC. Change any of them\n\
; here or in the menu over the game (F10); the launcher never writes this file again.\n",
    );
    for (key, value) in values {
        let section = setting(key).map_or(Section::Picture, |s| s.section);
        text = set(&text, key, &value, section);
    }
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_amd_card_starts_with_fsr_and_frame_generation_when_it_has_room() {
        let pc = Pc {
            vendor: Some("amd"),
            gpu_name: Some("AMD Radeon RX 7900 XTX".into()),
            vram_gb: Some(24.0),
            screen: Some((2560, 1440)),
        };
        let text = first_file(&pc).unwrap();
        assert_eq!(current(&text, "resolution"), "2560x1440");
        assert_eq!(current(&text, "upscaler"), "fsr");
        assert_eq!(current(&text, "frame_generation"), "2x");
        assert_eq!(current(&text, "frame_generator"), "fsr");
        assert_eq!(current(&text, "reflex"), DEFAULT);
        assert!(text.contains("[picture]\n"));
        // Every value is one larp offers.
        for (key, value) in recommended(&pc) {
            assert!(
                setting(key).unwrap().choices.contains(&value.as_str()),
                "{key}"
            );
        }
        let small = Pc {
            vram_gb: Some(8.0),
            ..pc
        };
        let text = first_file(&small).unwrap();
        assert_eq!(current(&text, "upscaler"), "fsr");
        assert_eq!(current(&text, "frame_generation"), DEFAULT);
    }

    #[test]
    fn an_nvidia_card_starts_with_dlss_and_an_odd_screen_keeps_larps_size() {
        let pc = Pc {
            vendor: Some("nvidia"),
            gpu_name: Some("NVIDIA GeForce RTX 3080 Ti".into()),
            vram_gb: Some(16.0),
            screen: Some((1366, 768)),
        };
        assert_eq!(recommended(&pc), [("upscaler", "dlss".to_owned())]);
        let rtx40 = Pc {
            gpu_name: Some("NVIDIA GeForce RTX 4080 SUPER".into()),
            ..pc
        };
        assert_eq!(
            recommended(&rtx40),
            [
                ("upscaler", "dlss".to_owned()),
                ("frame_generation", "2x".to_owned()),
                ("frame_generator", "dlss".to_owned()),
            ]
        );
        let small = Pc {
            vram_gb: Some(8.0),
            gpu_name: Some("NVIDIA GeForce RTX 4060 Laptop GPU".into()),
            ..rtx40
        };
        assert_eq!(recommended(&small).len(), 1);
        assert!(has_dlss_frame_generation("NVIDIA GeForce RTX 5070 Ti"));
        assert!(!has_dlss_frame_generation("NVIDIA GeForce GTX 1080"));
        assert!(!has_dlss_frame_generation("NVIDIA GeForce RTX 2070"));
        let nothing = Pc {
            vendor: None,
            gpu_name: None,
            vram_gb: None,
            screen: None,
        };
        assert!(first_file(&nothing).is_none());
    }

    /// A file as larp writes it, cut short, with a player's own comments and a `[layer]`
    /// section the launcher does not show.
    const FILE_TEXT: &str = "; The compatibility layer's settings for this title.\r\n\
;\r\n\
\r\n\
[picture]\r\n\
\r\n\
; Upscaler. What upscales the picture.\r\n\
upscaler = default\r\n\
upscaler_mode = quality ; mine\r\n\
reflex = on # boost stutters\r\n\
\r\n\
[untested]\r\n\
lod_scale = 2\r\n\
water_quality = default\r\n\
\r\n\
[layer]\r\n\
keep_graphics_pipelines = default\r\n";

    #[test]
    fn values_are_read_as_larp_reads_them() {
        assert_eq!(current(FILE_TEXT, "upscaler"), "default");
        assert_eq!(current(FILE_TEXT, "upscaler_mode"), "quality");
        assert_eq!(current(FILE_TEXT, "reflex"), "on");
        // An old key counts as the option's current one.
        assert_eq!(current(FILE_TEXT, "object_detail_distance"), "2");
        // Not in the file.
        assert_eq!(current(FILE_TEXT, "gamma"), "default");
        // The last line of a key wins, and a byte order mark does not hide the first line.
        assert_eq!(current("\u{FEFF}taa = 1\ntaa = 2\n", "taa"), "2");
        assert_eq!(current("\u{FEFF}taa = 1\n", "taa"), "1");
    }

    #[test]
    fn a_change_rewrites_only_its_own_line() {
        let changed = change(FILE_TEXT, "upscaler", "dlss").unwrap();
        assert_eq!(
            changed,
            FILE_TEXT.replace("upscaler = default\r\n", "upscaler = dlss\r\n")
        );
        // The line's inline comment and line ending stay.
        let changed = change(&changed, "reflex", "boost").unwrap();
        assert!(changed.contains("\r\nreflex = boost # boost stutters\r\n"));
        let changed = change(&changed, "upscaler_mode", "default").unwrap();
        assert!(changed.contains("\r\nupscaler_mode = default ; mine\r\n"));
        // An old key's line is rewritten under the current key, as larp saves it.
        let changed = change(&changed, "object_detail_distance", "1").unwrap();
        assert!(changed.contains("\r\nobject_detail_distance = 1\r\n"));
        assert!(!changed.contains("lod_scale"));
        // Back to where it started, but for the renamed key: every other byte is the same.
        let back = change(&changed, "upscaler", "default").unwrap();
        let back = change(&back, "reflex", "on").unwrap();
        let back = change(&back, "upscaler_mode", "quality").unwrap();
        let back = change(&back, "object_detail_distance", "2").unwrap();
        assert_eq!(
            back,
            FILE_TEXT.replace("lod_scale = 2", "object_detail_distance = 2")
        );
    }

    #[test]
    fn a_missing_key_goes_after_its_sections_last_entry() {
        let changed = change(FILE_TEXT, "gamma", "15").unwrap();
        assert!(changed.contains("reflex = on # boost stutters\r\ngamma = 15\r\n\r\n[untested]"));
        let changed = change(&changed, "map_msaa", "on").unwrap();
        assert!(changed.contains("water_quality = default\r\nmap_msaa = on\r\n\r\n[layer]"));
        assert!(changed.ends_with("[layer]\r\nkeep_graphics_pipelines = default\r\n"));
        assert_eq!(current(&changed, "gamma"), "15");
    }

    #[test]
    fn a_missing_section_goes_at_the_end() {
        assert_eq!(
            change("; mine\nupscaler = fsr", "map_msaa", "off").unwrap(),
            "; mine\nupscaler = fsr\n\n[untested]\nmap_msaa = off\n"
        );
        assert_eq!(change("", "taa", "0").unwrap(), "[picture]\ntaa = 0\n");
        // A section whose last line has no line ending gets one before the new key.
        assert_eq!(
            change("[picture]\ntaa = 1", "gamma", "15").unwrap(),
            "[picture]\ntaa = 1\ngamma = 15\n"
        );
    }

    #[test]
    fn a_byte_order_mark_stays() {
        let changed = change("\u{FEFF}taa = 1\r\n", "taa", "2").unwrap();
        assert_eq!(changed, "\u{FEFF}taa = 2\r\n");
    }

    #[test]
    fn only_larps_options_and_values_are_written() {
        assert_eq!(
            change(FILE_TEXT, "frame_rate", "60"),
            Err(Refused::UnknownKey)
        );
        assert_eq!(
            change(FILE_TEXT, "keep_graphics_pipelines", "on"),
            Err(Refused::UnknownKey)
        );
        assert_eq!(
            change(FILE_TEXT, "upscaler", "xess"),
            Err(Refused::UnknownValue)
        );
        // A hand-edited value the file has already may be chosen again.
        let edited = change("[picture]\nresolution = 1440p\n", "resolution", "1440p").unwrap();
        assert_eq!(edited, "[picture]\nresolution = 1440p\n");
    }

    #[test]
    fn the_view_lists_every_option_and_a_hand_edited_value() {
        let missing = view(None, false);
        assert!(!missing.exists);
        assert!(missing.options.iter().all(|o| o.value == DEFAULT));
        let v = view(
            Some("[picture]\nresolution = 1440p\nupscaler = DLSS\n"),
            true,
        );
        assert!(v.exists && v.running);
        assert_eq!(v.options.len(), SETTINGS.len());
        let resolution = v.options.iter().find(|o| o.key == "resolution").unwrap();
        assert_eq!(resolution.value, "1440p");
        assert_eq!(resolution.choices.last().map(String::as_str), Some("1440p"));
        // Another case of an offered value is no new choice.
        let upscaler = v.options.iter().find(|o| o.key == "upscaler").unwrap();
        assert_eq!(upscaler.choices.len(), 4);
    }

    #[test]
    fn every_option_is_larps_once_and_renamed_keys_lead_to_one() {
        for (i, s) in SETTINGS.iter().enumerate() {
            assert!(
                SETTINGS[i + 1..].iter().all(|other| other.key != s.key),
                "{} twice",
                s.key
            );
            assert!(!s.choices.is_empty() && !s.choices.contains(&DEFAULT));
        }
        for (old, new) in RENAMED_KEYS {
            assert!(setting(new).is_some(), "{new} is no option");
            assert!(setting(old).is_none(), "{old} is still an option");
        }
        assert!(SETTINGS.iter().any(|s| s.section == Section::Untested));
    }

    #[test]
    fn a_write_replaces_the_file() {
        let dir = std::env::temp_dir().join(format!("vil-larp-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.ini");
        std::fs::write(&path, FILE_TEXT).unwrap();
        let changed = change(FILE_TEXT, "taa", "0").unwrap();
        write(&path, &changed).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), changed);
        assert!(!path.with_extension("ini.part").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
