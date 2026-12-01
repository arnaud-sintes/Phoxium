//! Tube presets as data files (T-50, QUESTIONS PHY-4 and PHY-2 option D, ARCHITECTURE A13).
//!
//! A preset is a TOML file of `presets/tubes/` (embedded in the binary with `include_str!`) or of the user
//! directory `<settings dir>\presets\` (a user file with the same `id` replaces the shipped one):
//!
//! ```toml
//! schema = 1
//! id = "pvm-20m4u"                      # lower case letters, digits and '-'
//! name = "Sony PVM-20M4U (professional monitor)"
//! label = "based on published data for the Sony PVM-20M4U"
//! notes = "..."                         # confidence summary, defaults kept, source remarks
//! [params]                              # parameter id -> value, in physical units as in params/*.toml
//! mask_pitch_mm = 0.31
//! mask_type = "aperture_grille"         # enums by value name
//! [provenance]                          # one entry per [params] key: "<S|D|K|E>: <source>"
//! mask_pitch_mm = "S: CRT.md Sony professional table"
//! ```
//!
//! Validation (`Preset::parse`): an unknown top-level key, an unknown parameter id, a value of the wrong type,
//! an enum name that does not exist, a missing or malformed provenance entry, or a schema other than
//! [`SCHEMA_VERSION`] is an error that names the file and the key. A value is then checked like every other
//! input, by `Params::set_checked` (R-05): outside the soft range of the parameter table it is a warning
//! (`Preset::warnings`; the value is kept), outside the hard range it is clamped into it, and a cross-parameter
//! rule (`Params::constrain`) may lower it; both are a warning naming the file and the key, and the clamped
//! value is what the preset holds. A non-finite number (`nan`, `inf`) is dropped with a warning (the table
//! default stays). A bad value never makes the file unusable. Applying a preset sets its values onto `Params`
//! with `Params::set`; ids it does not list keep their table default, so a preset is always applied onto the
//! defaults (`Preset::params`).
//!
//! Host display (PHY-2 option D, P-1): `Preset::px_per_triad` and `option_d_suggestions` give the host pixels
//! per triad for a host output size, `Preset::host_note` the label "mask not resolvable on this host" below
//! [`OPTION_D_THRESHOLD_PX_PER_TRIAD`] (the oracle `crt_model::mask::option_d` is used for the list).
//! The tube is placed as in `placement.rs`: height fraction of the output, limited by the width.
//!
//! `amp_samples` (the amplifier sub-samples per source pixel, `FrameConstants::amp_k`) is a parameter, so a
//! preset carries it: [`recommended_amp_k`] gives the value the amplifier blur needs, and the shipped files
//! set it (a test checks).
//!
//! Option D and the mask tier: a preset is offered from [`OPTION_D_THRESHOLD_PX_PER_TRIAD`] (2.8 px per
//! triad), but `mask_tier = auto` prefilters the mask below 3 px per triad (tier C). A preset between the two
//! thresholds therefore sets `mask_tier = integrated`, and [`OptionDSuggestion::needs_integrated`] and
//! [`Preset::host_note`] tell it.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use crt_model::{
    beam::gaussian_amp_sigma_ns,
    mask::{option_d, tier, Tier, OPTION_D_THRESHOLD_PX_PER_TRIAD, TIER_B_MIN_PX_PER_TRIAD},
};

use crate::{
    params::{
        clamp_message, meta, Applied, Confidence, ParamType, ParamValue, Params, Rejected, MASK_TIER_INTEGRATED,
        MASK_TYPE_DELTA,
    },
    settings::{from_value, to_value},
};

/// Preset file schema version.
pub const SCHEMA_VERSION: u32 = 1;

/// Shown for a preset whose mask the host cannot resolve (PLAN P-1).
pub const NOT_RESOLVABLE_NOTE: &str = "mask not resolvable on this host";

/// Shown for a preset the host resolves only between [`OPTION_D_THRESHOLD_PX_PER_TRIAD`] and the tier B
/// threshold (3 px per triad) and whose `mask_tier` is `integrated`: the mask is drawn, without prefilter.
pub const INTEGRATED_NOTE: &str = "mask drawn with the integrated tier (ripple possible)";

/// Edge sigma (source px) at or below which the amp stage is an exact hold and extra samples change nothing
/// (`SIGMA_IDEAL` of `shaders/amp.comp`).
pub const AMP_SIGMA_IDEAL_PX: f64 = 0.01;

/// Edge sigma (source px) from which K = 16 is used. The T-33 follow-up measured the over-dimming of isolated
/// vertical lines at K = 4 against K = 16 (under 0.4 points everywhere): 2.3 / 2.6 / 2.0 / 1.1 points at
/// 5 / 8 / 15 / 30 MHz, that is at sigma 0.142 / 0.089 / 0.047 / 0.024 px with the 5.37 MHz clock. Every
/// measured point needs K = 16, and the error falls roughly linearly to the ideal limit (about 0.5 points at
/// 0.01 px), so 0.02 px, between the ideal limit and the smallest measured sigma, is where K = 16 starts.
pub const AMP_SIGMA_K16_PX: f64 = 0.02;

/// The amplifier edge sigma in source pixels that the amp stage uses for the slower edge:
/// `0.1325 x pixel clock / bandwidth` (`crt_model::beam::gaussian_amp_sigma_ns`), times the fall/rise ratio
/// when above 1 (peaking is not counted).
pub fn amp_sigma_px(params: &Params) -> f64 {
    let rise =
        gaussian_amp_sigma_ns(f64::from(params.amp_bandwidth_mhz)) * 1e-3 * f64::from(params.amp_pixel_clock_mhz);
    rise * f64::from(params.amp_fall_rise_ratio).max(1.0)
}

/// Amplifier sub-samples per native pixel that `params` needs, from the blur in source pixels
/// ([`amp_sigma_px`]): 4 (the pipeline default) when the amplifier is ideal (at most
/// [`AMP_SIGMA_IDEAL_PX`]), 16 from [`AMP_SIGMA_K16_PX`], 8 in the unmeasured gap between. The result is the
/// `amp_samples` value of a shipped preset (computed for the table's default pixel clock; a source with another
/// clock needs it recomputed).
pub fn recommended_amp_k(params: &Params) -> i32 {
    let sigma = amp_sigma_px(params);
    if sigma <= AMP_SIGMA_IDEAL_PX {
        crate::gpu::AMP_K as i32
    } else if sigma < AMP_SIGMA_K16_PX {
        8
    } else {
        16
    }
}

/// The shipped presets, in menu order: (file name, text).
const EMBEDDED: &[(&str, &str)] = &[
    (
        "01-pvm-20m4u.toml",
        include_str!("../../../presets/tubes/01-pvm-20m4u.toml"),
    ),
    (
        "02-bvm-20f1u.toml",
        include_str!("../../../presets/tubes/02-bvm-20f1u.toml"),
    ),
    (
        "03-kv-trinitron-tv.toml",
        include_str!("../../../presets/tubes/03-kv-trinitron-tv.toml"),
    ),
    (
        "04-gdm-f520.toml",
        include_str!("../../../presets/tubes/04-gdm-f520.toml"),
    ),
    (
        "05-slot-tv-26in.toml",
        include_str!("../../../presets/tubes/05-slot-tv-26in.toml"),
    ),
    (
        "06-tv-13in.toml",
        include_str!("../../../presets/tubes/06-tv-13in.toml"),
    ),
    (
        "07-cromaclear-17in.toml",
        include_str!("../../../presets/tubes/07-cromaclear-17in.toml"),
    ),
    (
        "08-arcade-19in.toml",
        include_str!("../../../presets/tubes/08-arcade-19in.toml"),
    ),
    (
        "09-vga-15in.toml",
        include_str!("../../../presets/tubes/09-vga-15in.toml"),
    ),
    (
        "10-delta-17in.toml",
        include_str!("../../../presets/tubes/10-delta-17in.toml"),
    ),
    (
        "11-kv-trinitron-rgb.toml",
        include_str!("../../../presets/tubes/11-kv-trinitron-rgb.toml"),
    ),
];

/// A preset file that cannot be used: the message names the file and, when it applies, the key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresetError {
    pub file: String,
    pub message: String,
}

impl std::fmt::Display for PresetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "preset {}: {}", self.file, self.message)
    }
}

impl std::error::Error for PresetError {}

/// Confidence tag and source of one preset value (`CRT.md` tags).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Provenance {
    pub tag: Confidence,
    pub source: String,
}

/// Where a preset comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    Embedded,
    User(PathBuf),
}

/// One tube preset.
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub label: String,
    pub notes: String,
    /// File name (embedded) or path (user), as used in messages.
    pub file: String,
    pub origin: Origin,
    /// Parameter id and value, in file order of the table (sorted by id).
    pub values: Vec<(&'static str, ParamValue)>,
    pub provenance: BTreeMap<String, Provenance>,
    /// One text per value outside its soft range.
    pub warnings: Vec<String>,
}

fn err(file: &str, message: impl Into<String>) -> PresetError {
    PresetError {
        file: file.to_string(),
        message: message.into(),
    }
}

fn tag_of(c: char) -> Option<Confidence> {
    Some(match c {
        'S' => Confidence::Sourced,
        'D' => Confidence::Derived,
        'K' => Confidence::Known,
        'E' => Confidence::Estimate,
        _ => return None,
    })
}

/// Components of a value, for the soft range check.
fn components(v: ParamValue) -> Vec<f64> {
    match v {
        ParamValue::F32(x) => vec![f64::from(x)],
        ParamValue::I32(x) => vec![f64::from(x)],
        ParamValue::Vec2(a) => a.iter().map(|x| f64::from(*x)).collect(),
        ParamValue::Vec3(a) => a.iter().map(|x| f64::from(*x)).collect(),
        ParamValue::Vec4(a) => a.iter().map(|x| f64::from(*x)).collect(),
        ParamValue::Bool(_) | ParamValue::Enum(_) => Vec::new(),
    }
}

/// A value as the preset files write it: enums by value name, floats in their shortest decimal form (so a
/// saved 0.31 reads back as the same f32 and the file shows 0.31, not 0.3100000023841858).
fn file_value(id: &str, v: ParamValue) -> toml::Value {
    use toml::Value as V;
    let float = |x: f32| V::Float(x.to_string().parse().unwrap_or(f64::from(x)));
    let arr = |a: &[f32]| V::Array(a.iter().map(|x| float(*x)).collect());
    match v {
        ParamValue::F32(x) => float(x),
        ParamValue::Enum(i) => match meta(id).and_then(|m| m.values.get(i as usize)) {
            Some(name) => V::String((*name).to_string()),
            None => V::Integer(i64::from(i)),
        },
        ParamValue::Vec2(a) => arr(&a),
        ParamValue::Vec3(a) => arr(&a),
        ParamValue::Vec4(a) => arr(&a),
        other => to_value(other),
    }
}

/// Longest user preset name, in characters.
pub const MAX_PRESET_NAME: usize = 60;

/// Largest user preset file read from the presets folder at start (a shipped preset is about 5 KB; the import
/// limit, `preset_files::MAX_IMPORT_BYTES`, is the same).
pub const MAX_USER_PRESET_BYTES: u64 = 256 * 1024;

/// Reads the text file `path`, at most `max` bytes: a larger file (by its size or by what the read finds, a file
/// still growing) or one that is not UTF-8 is an error with a short reason; nothing past the limit is held.
pub fn read_bounded(path: &Path, max: u64) -> Result<String, String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(max + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > max {
        return Err(format!("larger than {} KB, skipped", max / 1024));
    }
    String::from_utf8(bytes).map_err(|_| "not UTF-8 text, skipped".to_string())
}

/// Whether `id` is a name Windows reserves for a device (`con`, `prn`, `aux`, `nul`, `com1` to `com9`, `lpt1` to
/// `lpt9`): a file called so (`con.toml` too) is the device, not a file.
pub fn is_reserved_device_name(id: &str) -> bool {
    matches!(id, "con" | "prn" | "aux" | "nul")
        || ((id.starts_with("com") || id.starts_with("lpt"))
            && id.len() == 4
            && id.as_bytes()[3].is_ascii_digit()
            && id.as_bytes()[3] != b'0')
}

/// The file id of a user preset called `name`: lower case ASCII letters and digits, every other run of
/// characters one `-` (`My Trinitron 2` -> `my-trinitron-2`; a name Windows reserves for a device, `Con`, and
/// `Default` (the wear map of the no-preset state) get `-preset` after them). `None` when nothing is left.
pub fn preset_id_for(name: &str) -> Option<String> {
    let mut id = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            id.push(c.to_ascii_lowercase());
        } else if !id.ends_with('-') && !id.is_empty() {
            id.push('-');
        }
    }
    let mut id = id.trim_end_matches('-').to_string();
    // `default` is the name of the wear map of the state with no preset (`tube_state::state_path`): a preset with that
    // id would share the burn-in of every preset-less run.
    if is_reserved_device_name(&id) || id == "default" {
        id.push_str("-preset");
    }
    (!id.is_empty()).then_some(id)
}

fn is_valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn string_field(table: &toml::Table, key: &str, file: &str) -> Result<String, PresetError> {
    match table.get(key) {
        Some(toml::Value::String(s)) if !s.trim().is_empty() => Ok(s.clone()),
        Some(_) => Err(err(file, format!("'{key}' must be a non-empty string"))),
        None => Err(err(file, format!("missing key '{key}'"))),
    }
}

impl Preset {
    /// Whether the preset comes from the user folder (a user file replacing a shipped id included).
    pub fn is_user(&self) -> bool {
        matches!(self.origin, Origin::User(_))
    }

    /// Parses and validates a preset file. `file` names it in messages.
    pub fn parse(file: &str, text: &str, origin: Origin) -> Result<Preset, PresetError> {
        let table: toml::Table = text.parse().map_err(|e: toml::de::Error| err(file, e.to_string()))?;
        for key in table.keys() {
            if !["schema", "id", "name", "label", "notes", "params", "provenance"].contains(&key.as_str()) {
                return Err(err(file, format!("unknown key '{key}'")));
            }
        }
        match table.get("schema") {
            Some(toml::Value::Integer(v)) if *v == i64::from(SCHEMA_VERSION) => {}
            Some(toml::Value::Integer(v)) => {
                return Err(err(
                    file,
                    format!("schema version {v} is not supported (expected {SCHEMA_VERSION})"),
                ))
            }
            Some(_) => return Err(err(file, "'schema' must be an integer")),
            None => return Err(err(file, "missing key 'schema'")),
        }
        let id = string_field(&table, "id", file)?;
        if !is_valid_id(&id) {
            return Err(err(
                file,
                format!("id '{id}' must use lower case letters, digits and '-'"),
            ));
        }
        let name = string_field(&table, "name", file)?;
        let label = string_field(&table, "label", file)?;
        let notes = table
            .get("notes")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let params = table
            .get("params")
            .and_then(|v| v.as_table())
            .ok_or_else(|| err(file, "missing table [params]"))?;
        let prov = table
            .get("provenance")
            .and_then(|v| v.as_table())
            .ok_or_else(|| err(file, "missing table [provenance]"))?;

        let mut values = Vec::new();
        let mut warnings = Vec::new();
        // The values applied in file order onto the defaults, as `Preset::params` will: the cross-parameter rules
        // see the same neighbours here as there.
        let mut acc = Params::default();
        let mut dropped = Vec::new();
        for (key, raw) in params {
            let m = meta(key).ok_or_else(|| err(file, format!("unknown parameter id '{key}'")))?;
            let wrong = || err(file, format!("parameter '{key}': expected a value of type {:?}", m.ty));
            let value = match (m.ty, raw) {
                (ParamType::Enum, toml::Value::String(s)) => {
                    let i =
                        m.values.iter().position(|v| v == s).ok_or_else(|| {
                            err(file, format!("parameter '{key}': '{s}' is not one of {:?}", m.values))
                        })?;
                    ParamValue::Enum(i as u32)
                }
                (ParamType::Enum, _) => return Err(wrong()),
                (ty, raw) => from_value(ty, raw).ok_or_else(wrong)?,
            };
            let stored = match acc.set_checked(m.id, value) {
                Ok(Applied::Exact) => value,
                Ok(Applied::Clamped(stored)) => {
                    let w = format!("{file}: {}", clamp_message(m.id, value, stored));
                    crate::params::notify(w.clone());
                    warnings.push(w);
                    stored
                }
                Err(why) => {
                    let w = format!("{file}: parameter '{key}' = {raw}: {why}, ignored (the table default is kept)");
                    crate::params::notify(w.clone());
                    warnings.push(w);
                    dropped.push(key.clone());
                    continue;
                }
            };
            if let (Some((lo, hi)), true, true) = (m.soft_range, !components(stored).is_empty(), stored == value) {
                // Bounds in f32, like the table's own range test: 1.6 as f32 is above 1.6 as f64.
                if components(stored)
                    .iter()
                    .any(|c| !((lo as f32)..=(hi as f32)).contains(&(*c as f32)))
                {
                    warnings.push(format!(
                        "{file}: parameter '{key}' = {raw} is outside its soft range {lo} to {hi} {}",
                        m.unit
                    ));
                }
            }
            values.push((m.id, stored));
        }
        let mut provenance = BTreeMap::new();
        for (key, raw) in prov {
            if !params.contains_key(key) {
                return Err(err(file, format!("provenance for '{key}', which is not in [params]")));
            }
            if dropped.contains(key) {
                continue;
            }
            let bad = || err(file, format!("provenance of '{key}' must read \"<S|D|K|E>: <source>\""));
            let s = raw.as_str().ok_or_else(bad)?;
            let (head, source) = s.split_once(':').ok_or_else(bad)?;
            let mut chars = head.chars();
            let tag = chars.next().and_then(tag_of).filter(|_| chars.next().is_none());
            let (Some(tag), true) = (tag, !source.trim().is_empty()) else {
                return Err(bad());
            };
            provenance.insert(
                key.clone(),
                Provenance {
                    tag,
                    source: source.trim().to_string(),
                },
            );
        }
        if let Some(key) = params
            .keys()
            .find(|k| !provenance.contains_key(*k) && !dropped.contains(k))
        {
            return Err(err(file, format!("parameter '{key}' has no provenance entry")));
        }
        Ok(Preset {
            id,
            name,
            label,
            notes,
            file: file.to_string(),
            origin,
            values,
            provenance,
            warnings,
        })
    }

    /// Sets the preset values onto `params` (other ids are left as they are).
    pub fn apply(&self, params: &mut Params) {
        for (id, v) in &self.values {
            // Every value was validated against the table at parse time.
            let ok = params.set(id, *v);
            debug_assert!(ok, "preset {}: '{id}' rejected", self.file);
        }
    }

    /// The table defaults with the preset applied.
    pub fn params(&self) -> Params {
        let mut p = Params::default();
        self.apply(&mut p);
        p
    }

    /// A user preset holding `params`: every id whose value differs from the table default, each with the
    /// provenance `E: user` (the source of a value the user set; the tag is an estimate by definition).
    pub fn from_params(id: &str, name: &str, params: &Params) -> Result<Preset, PresetError> {
        let file = format!("{id}.toml");
        if !is_valid_id(id) {
            return Err(err(
                &file,
                format!("id '{id}' must use lower case letters, digits and '-'"),
            ));
        }
        if name.trim().is_empty() {
            return Err(err(&file, "the name must not be empty"));
        }
        let mut values = Vec::new();
        let mut provenance = BTreeMap::new();
        for m in crate::params::PARAMS_META {
            if let Some(v) = params.get(m.id).filter(|v| *v != m.default) {
                values.push((m.id, v));
                provenance.insert(
                    m.id.to_string(),
                    Provenance {
                        tag: Confidence::Estimate,
                        source: "user".to_string(),
                    },
                );
            }
        }
        Ok(Preset {
            id: id.to_string(),
            name: name.to_string(),
            label: "saved from the live parameters (user preset)".to_string(),
            notes: "Values that differ from the table defaults, saved by the user.".to_string(),
            file,
            origin: Origin::User(PathBuf::new()),
            values,
            provenance,
            warnings: Vec::new(),
        })
    }

    /// This preset rewritten with the live `params` ("Update"): the same id, name, label and notes, and the
    /// provenance of every value that did not change (a hand-written or imported preset keeps its sources; only the
    /// values the user moved become `E: user`).
    pub fn updated_with(&self, params: &Params) -> Result<Preset, PresetError> {
        let mut p = Preset::from_params(&self.id, &self.name, params)?;
        p.label = self.label.clone();
        p.notes = self.notes.clone();
        for (id, v) in &p.values {
            let same = self.values.iter().any(|(old_id, old)| old_id == id && old == v);
            if let (true, Some(pv)) = (same, self.provenance.get(*id)) {
                p.provenance.insert((*id).to_string(), pv.clone());
            }
        }
        Ok(p)
    }

    /// The preset file text, in the schema of the shipped files (`Preset::parse` reads it back).
    pub fn to_toml(&self) -> String {
        let mut t = toml::Table::new();
        t.insert("schema".into(), toml::Value::Integer(i64::from(SCHEMA_VERSION)));
        t.insert("id".into(), toml::Value::String(self.id.clone()));
        t.insert("name".into(), toml::Value::String(self.name.clone()));
        t.insert("label".into(), toml::Value::String(self.label.clone()));
        if !self.notes.is_empty() {
            t.insert("notes".into(), toml::Value::String(self.notes.clone()));
        }
        let mut params = toml::Table::new();
        for (id, v) in &self.values {
            params.insert((*id).to_string(), file_value(id, *v));
        }
        let mut prov = toml::Table::new();
        for (id, p) in &self.provenance {
            prov.insert(
                id.clone(),
                toml::Value::String(format!("{}: {}", p.tag.tag(), p.source)),
            );
        }
        t.insert("params".into(), toml::Value::Table(params));
        t.insert("provenance".into(), toml::Value::Table(prov));
        toml::to_string(&t).expect("a table of strings, numbers and arrays serialises")
    }

    /// Writes the preset to `dir\<id>.toml` (atomically: temporary file, then rename) and returns the path.
    /// `dir` is created when missing; it is normally [`user_dir`].
    pub fn save(&self, dir: &Path) -> crate::Res<PathBuf> {
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{}.toml", self.id));
        let tmp = dir.join(format!("{}.toml.tmp", self.id));
        fs::write(&tmp, self.to_toml())?;
        fs::rename(&tmp, &path)?;
        Ok(path)
    }

    /// The overrides of `current` against this preset: the ids whose value differs from the preset applied
    /// onto the defaults (T-53 "diff vs preset", T-51 settings overrides).
    pub fn diff(&self, current: &Params) -> BTreeMap<String, toml::Value> {
        diff_overrides(&self.params(), current)
    }

    /// The preset with `overrides` (as stored in the settings) applied; returns the parameters and one
    /// warning per override that could not be applied or was clamped ([`apply_overrides_checked`]).
    pub fn with_overrides(&self, overrides: &BTreeMap<String, toml::Value>) -> (Params, Vec<String>) {
        let mut p = self.params();
        let warnings = apply_overrides_checked(&mut p, overrides, crate::settings::SETTINGS_FILE);
        (p, warnings)
    }

    /// Host pixels per millimetre of the tube on a `host` output (width, height) in pixels: the tube raster
    /// takes `tube_height_fraction` of the height and is limited by the width (`placement.rs`).
    pub fn px_per_mm(&self, host: (u32, u32)) -> f64 {
        host_px_per_mm(&self.params(), host)
    }

    /// Horizontal triad pitch in mm (the delta pitch P times 0.866).
    pub fn triad_pitch_mm(&self) -> f64 {
        triad_pitch_mm(&self.params())
    }

    /// Triads across the visible width.
    pub fn triads_across(&self) -> f64 {
        triads_across(&self.params())
    }

    /// Host pixels per triad on a `host` output.
    pub fn px_per_triad(&self, host: (u32, u32)) -> f64 {
        let p = self.params();
        host_px_per_mm(&p, host) * triad_pitch_mm(&p)
    }

    /// Accuracy tier of the mask on `host` (PHY-2).
    pub fn tier(&self, host: (u32, u32)) -> Tier {
        tier(self.px_per_triad(host))
    }

    /// True when the host gives this preset at least [`OPTION_D_THRESHOLD_PX_PER_TRIAD`] but fewer than the
    /// tier B threshold (3) px per triad: option D offers it, but `mask_tier = auto` would still prefilter
    /// the mask (tier C), so it needs the integrated tier.
    pub fn needs_integrated_tier(&self, host: (u32, u32)) -> bool {
        let ppt = self.px_per_triad(host);
        (OPTION_D_THRESHOLD_PX_PER_TRIAD..TIER_B_MIN_PX_PER_TRIAD).contains(&ppt)
    }

    /// The label of the preset on `host` (PLAN P-1), or `None` when the mask is resolved:
    /// - [`NOT_RESOLVABLE_NOTE`] below [`OPTION_D_THRESHOLD_PX_PER_TRIAD`], and also between that and 3 px per
    ///   triad when the preset's `mask_tier` is not `integrated` (the shader then averages the mask away);
    /// - [`INTEGRATED_NOTE`] between the two thresholds when `mask_tier` is `integrated`.
    pub fn host_note(&self, host: (u32, u32)) -> Option<&'static str> {
        if self.px_per_triad(host) < OPTION_D_THRESHOLD_PX_PER_TRIAD {
            Some(NOT_RESOLVABLE_NOTE)
        } else if self.needs_integrated_tier(host) {
            Some(if self.params().mask_tier == MASK_TIER_INTEGRATED {
                INTEGRATED_NOTE
            } else {
                NOT_RESOLVABLE_NOTE
            })
        } else {
            None
        }
    }

    /// Bandwidth-dependent `amp_k` for this preset ([`recommended_amp_k`]).
    pub fn recommended_amp_k(&self) -> i32 {
        recommended_amp_k(&self.params())
    }
}

fn host_px_per_mm(p: &Params, host: (u32, u32)) -> f64 {
    let h_mm = f64::from(p.tube_visible_height_mm);
    let w_mm = h_mm * f64::from(p.tube_aspect);
    let by_height = f64::from(host.1) * f64::from(p.tube_height_fraction) / h_mm;
    let by_width = f64::from(host.0) / w_mm;
    by_height.min(by_width)
}

fn triad_pitch_mm(p: &Params) -> f64 {
    let pitch = f64::from(p.mask_pitch_mm);
    if p.mask_type == MASK_TYPE_DELTA {
        pitch * 3.0_f64.sqrt() / 2.0
    } else {
        pitch
    }
}

fn triads_across(p: &Params) -> f64 {
    f64::from(p.tube_visible_height_mm) * f64::from(p.tube_aspect) / triad_pitch_mm(p)
}

/// Applies parameter overrides (id to TOML value, as `settings.toml` stores them) onto `params` through
/// `Params::set_checked`, and returns one warning per problem, each starting with `origin` (the file or the
/// table they come from): an unknown id or a malformed value is skipped, a non-finite number is skipped (the
/// value is kept), a value outside the hard range or against a cross-parameter rule is clamped
/// ([`crate::params::clamp_message`]). Clamps and non-finite values are also recorded as menu notices
/// ([`crate::params::notify`]). Never fails: a bad value never stops the startup.
pub fn apply_overrides_checked(
    params: &mut Params,
    overrides: &BTreeMap<String, toml::Value>,
    origin: &str,
) -> Vec<String> {
    let mut warnings = Vec::new();
    for (id, val) in overrides {
        let Some(m) = meta(id) else {
            warnings.push(format!("{origin}: unknown parameter '{id}' ignored"));
            continue;
        };
        let Some(v) = crate::settings::from_value_for(m, val) else {
            warnings.push(format!("{origin}: invalid value for parameter '{id}' ignored"));
            continue;
        };
        match params.set_checked(id, v) {
            Ok(Applied::Exact) => {}
            Ok(Applied::Clamped(stored)) => {
                let w = format!("{origin}: {}", clamp_message(id, v, stored));
                crate::params::notify(w.clone());
                warnings.push(w);
            }
            Err(why) => {
                let w = format!("{origin}: parameter '{id}' = {val}: {why}, ignored (the value is kept)");
                if why == Rejected::NonFinite {
                    crate::params::notify(w.clone());
                }
                warnings.push(w);
            }
        }
    }
    warnings
}

/// The ids whose value in `params` differs from `base`, with their values (as `settings` stores overrides).
pub fn diff_overrides(base: &Params, params: &Params) -> BTreeMap<String, toml::Value> {
    let mut out = BTreeMap::new();
    for m in crate::params::PARAMS_META {
        if let (Some(a), Some(b)) = (base.get(m.id), params.get(m.id)) {
            if a != b {
                out.insert(m.id.to_string(), crate::settings::to_value_for(m, b));
            }
        }
    }
    out
}

/// Option D (PHY-2): the presets of `presets` (indices) whose mask the `host` output resolves, that is at
/// least [`OPTION_D_THRESHOLD_PX_PER_TRIAD`] px per triad, computed with `crt_model::mask::option_d`.
pub fn option_d_suggestions(presets: &[Preset], host: (u32, u32)) -> Vec<usize> {
    option_d_detail(presets, host).iter().map(|s| s.index).collect()
}

/// One option D suggestion: the preset (index in the list) and whether it needs `mask_tier = integrated`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionDSuggestion {
    pub index: usize,
    /// 2.8 <= px per triad < 3 on the host: `mask_tier = auto` would prefilter this mask (tier C), so the
    /// mask is drawn only with the integrated tier (ripple possible). The shipped presets in that range set
    /// it; for any other, the UI must set `mask_tier` to `integrated` when applying it.
    pub needs_integrated: bool,
}

/// [`option_d_suggestions`] with, for each suggestion, whether it needs the integrated mask tier.
pub fn option_d_detail(presets: &[Preset], host: (u32, u32)) -> Vec<OptionDSuggestion> {
    // The tubes differ in size, so each one is placed on its own: its image is `visible width * px_per_mm`
    // pixels wide and holds `triads across` triads, which is what the oracle takes.
    presets
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            let params = p.params();
            let triads = triads_across(&params);
            let width_px = f64::from(params.tube_visible_height_mm)
                * f64::from(params.tube_aspect)
                * host_px_per_mm(&params, host);
            !option_d(&[(0, triads)], width_px, OPTION_D_THRESHOLD_PX_PER_TRIAD).is_empty()
        })
        .map(|(index, p)| OptionDSuggestion {
            index,
            needs_integrated: p.needs_integrated_tier(host),
        })
        .collect()
}

/// The order of two displayed names in the lists the user picks from: case-insensitive lexicographic (digits
/// compare as text, so "13 in" comes before "9 in"), the exact text breaking a tie so the order is deterministic.
pub fn name_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

/// Where the user group starts in a list that shows the shipped entries first and then the user ones (`user`
/// tells, entry by entry, whether it is a user one): the index of the first user entry, `None` when the list has
/// no shipped entry before it or no user entry at all. The place of the separator of a preset combo: it is drawn
/// only when both groups are shown.
pub fn group_break(user: impl IntoIterator<Item = bool>) -> Option<usize> {
    user.into_iter().position(|u| u).filter(|&i| i > 0)
}

/// The presets in the order the menu shows them: the shipped ones, then the user ones (a user preset that
/// replaces a shipped id is a user preset), each group sorted by name ([`name_order`]), the id breaking a tie.
/// The one source of order: the preset combos and the previous and next preset hotkeys read it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Library {
    presets: Vec<Preset>,
    /// Files that were skipped (errors) and values outside soft ranges (warnings), in load order.
    pub warnings: Vec<String>,
}

/// The directory of user presets next to `settings.toml`.
pub fn user_dir(settings_dir: &Path) -> PathBuf {
    settings_dir.join("presets")
}

impl Library {
    /// The presets embedded in the binary. A shipped file that fails to parse is reported in `warnings`
    /// (the test suite requires none).
    pub fn embedded() -> Library {
        let mut lib = Library::default();
        for (file, text) in EMBEDDED {
            lib.add(Preset::parse(&format!("presets/tubes/{file}"), text, Origin::Embedded));
        }
        lib.sort();
        lib
    }

    /// The embedded presets plus the `*.toml` files of `dir` (read in file name order, each at most
    /// [`MAX_USER_PRESET_BYTES`]: a larger file is skipped with a warning, never read whole). A user preset with the id
    /// of a shipped one replaces it (and becomes a user preset); others are added. A broken user file is skipped
    /// with a warning naming the file and key. The result is in menu order (see [`Library`]).
    pub fn load(dir: Option<&Path>) -> Library {
        let mut lib = Library::embedded();
        let Some(dir) = dir else { return lib };
        let Ok(rd) = fs::read_dir(dir) else { return lib };
        let mut files: Vec<PathBuf> = rd
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("toml")))
            .collect();
        files.sort();
        for path in files {
            let shown = path.display().to_string();
            match read_bounded(&path, MAX_USER_PRESET_BYTES) {
                Ok(text) => lib.add(Preset::parse(&shown, &text, Origin::User(path.clone()))),
                Err(e) => lib.warnings.push(format!("preset {shown}: {e}")),
            }
        }
        lib.sort();
        lib
    }

    /// Puts the presets in menu order: shipped before user, then by name, then by id.
    fn sort(&mut self) {
        self.presets.sort_by(|a, b| {
            a.is_user()
                .cmp(&b.is_user())
                .then_with(|| name_order(&a.name, &b.name))
                .then_with(|| a.id.cmp(&b.id))
        });
    }

    fn add(&mut self, parsed: Result<Preset, PresetError>) {
        match parsed {
            Ok(p) => {
                self.warnings.extend(p.warnings.iter().cloned());
                match self.presets.iter_mut().find(|q| q.id == p.id) {
                    Some(slot) => {
                        // A user file replacing a shipped preset is the documented way to override it; two
                        // user files with one id is a mistake the later (by file name) one wins silently.
                        if matches!(slot.origin, Origin::User(_)) {
                            self.warnings.push(format!(
                                "preset {}: id '{}' is already defined by {}; this file replaces it",
                                p.file, p.id, slot.file
                            ));
                        }
                        *slot = p;
                    }
                    None => self.presets.push(p),
                }
            }
            Err(e) => self.warnings.push(e.to_string()),
        }
    }

    /// The presets in menu order: shipped ones sorted by name, then user ones sorted by name.
    pub fn list(&self) -> &[Preset] {
        &self.presets
    }

    /// Where the user presets start in [`Library::list`], `None` when there are no shipped or no user presets
    /// (no separator to draw).
    pub fn user_start(&self) -> Option<usize> {
        group_break(self.presets.iter().map(Preset::is_user))
    }

    pub fn find(&self, id: &str) -> Option<&Preset> {
        self.presets.iter().find(|p| p.id == id)
    }

    fn position(&self, current: Option<&str>) -> Option<usize> {
        current.and_then(|id| self.presets.iter().position(|p| p.id == id))
    }

    /// The preset after `current` in menu order, wrapping around (T-54 "next"). With no or an unknown
    /// current preset, the first one.
    pub fn next(&self, current: Option<&str>) -> Option<&Preset> {
        let n = self.presets.len();
        let i = self.position(current).map_or(0, |i| (i + 1) % n.max(1));
        self.presets.get(i)
    }

    /// The preset before `current`, wrapping around (T-54 "previous"). With no or an unknown current preset,
    /// the last one.
    pub fn previous(&self, current: Option<&str>) -> Option<&Preset> {
        let n = self.presets.len();
        let i = self.position(current).map_or(n.wrapping_sub(1), |i| (i + n - 1) % n);
        self.presets.get(i)
    }

    /// Indices of the presets that `host` resolves ([`option_d_suggestions`]).
    pub fn option_d(&self, host: (u32, u32)) -> Vec<usize> {
        option_d_suggestions(&self.presets, host)
    }

    /// The suggestions of [`Library::option_d`] with whether each needs the integrated mask tier.
    pub fn option_d_detail(&self, host: (u32, u32)) -> Vec<OptionDSuggestion> {
        option_d_detail(&self.presets, host)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::PARAMS_META;
    use crt_model::beam::SpotGrowth;

    const HOST: (u32, u32) = (2560, 1440);

    fn lib() -> Library {
        let l = Library::embedded();
        assert!(l.warnings.is_empty(), "{:?}", l.warnings);
        l
    }

    fn sample(extra: &str) -> String {
        format!(
            "schema = 1\nid = \"x\"\nname = \"X\"\nlabel = \"l\"\n[params]\nexposure = 0.5\n{extra}\n[provenance]\nexposure = \"E: test\"\n"
        )
    }

    /// The shipped presets in the order of their files (`01-...` to `11-...`), the numbering the PHY-4 tables and
    /// PLAN P-1 use; the menu order is by name ([`Library::list`]).
    fn in_file_order(l: &Library) -> Vec<&Preset> {
        let mut v: Vec<&Preset> = l.list().iter().collect();
        v.sort_by(|a, b| a.file.cmp(&b.file));
        v
    }

    /// The file number (1 to 11) of the preset at `index` of the menu list.
    fn file_number(l: &Library, index: usize) -> usize {
        let p = &l.list()[index];
        in_file_order(l).iter().position(|q| q.id == p.id).unwrap() + 1
    }

    #[test]
    fn eleven_presets_load_in_name_order_with_unique_ids() {
        let l = lib();
        assert_eq!(l.list().len(), 11);
        let names: Vec<&str> = l.list().iter().map(|p| p.name.as_str()).collect();
        let mut sorted = names.clone();
        sorted.sort_by(|a, b| name_order(a, b));
        assert_eq!(names, sorted);
        assert_eq!(l.list()[0].id, "tv-13in", "digits compare as text: 13 in comes first");
        assert_eq!(l.list()[10].id, "pvm-20m4u");
        assert_eq!(l.user_start(), None, "no user preset, no separator");
        let mut ids: Vec<&str> = l.list().iter().map(|p| p.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 11);
        for p in l.list() {
            assert!(p.label.starts_with("based on published data for"), "{}", p.id);
            assert!(!p.notes.is_empty(), "{}", p.id);
            assert_eq!(p.origin, Origin::Embedded);
        }
    }

    #[test]
    fn every_value_has_provenance_and_is_inside_its_soft_range() {
        for p in lib().list() {
            assert_eq!(p.values.len(), p.provenance.len(), "{}", p.id);
            assert!(p.warnings.is_empty(), "{}: {:?}", p.id, p.warnings);
            for (id, v) in &p.values {
                assert!(p.provenance.contains_key(*id), "{}: {id}", p.id);
                let m = meta(id).unwrap();
                if let Some((lo, hi)) = m.soft_range {
                    for c in components(*v) {
                        assert!(
                            ((lo as f32)..=(hi as f32)).contains(&(c as f32)),
                            "{}: {id} = {c}",
                            p.id
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn presets_follow_the_recorded_policies() {
        for p in lib().list() {
            let q = p.params();
            assert!(!q.output_match_srgb, "{}: tube-faithful (COL-2)", p.id);
            assert_eq!(q.output_dither, crate::params::OUTPUT_DITHER_NOISE, "{}", p.id);
            assert!(
                q.amp_bandwidth_mhz != 100.0 || p.id == "vga-15in",
                "{}: own bandwidth",
                p.id
            );
            // Dampers: only grilles have them.
            let grille = q.mask_type == crate::params::MASK_TYPE_APERTURE_GRILLE;
            assert_eq!(q.mask_damper_count > 0, grille, "{}", p.id);
            // Unmasked white within panel white: the linear sRGB maximum of the tube white at Y = 1, times
            // exposure, is <= 1. This is the white balance limit only: the mask and scanline peaks lift elements
            // above it, handled by the headroom mode (T-84, D-16, T-84b: every preset inherits the auto default; the flat-white
            // chain test of tests/presets.rs measures what each mode keeps).
            let w = xy_to_srgb_max(q.tube_white_xy);
            assert!(w * f64::from(q.exposure) <= 1.0 + 1e-3, "{}: white clips ({w})", p.id);
            assert_eq!(
                q.output_headroom_mode,
                crate::params::OUTPUT_HEADROOM_MODE_AUTO,
                "{}: D-16",
                p.id
            );
            // Slow-rise direction on consumer amplifiers (r < 1 dims isolated pixels), symmetric elsewhere.
            assert!(q.amp_fall_rise_ratio <= 1.0, "{}", p.id);
        }
        let l = lib();
        assert_eq!(l.find("pvm-20m4u").unwrap().params().mask_damper_count, 2);
        assert_eq!(l.find("bvm-20f1u").unwrap().params().mask_damper_count, 2);
        assert_eq!(l.find("kv-trinitron-tv").unwrap().params().exposure, 0.81);
    }

    /// Linear sRGB of the light of XYZ (Rec.709 matrix).
    fn xyz_to_srgb(xyz: [f64; 3]) -> [f64; 3] {
        let [x, y, z] = xyz;
        [
            3.2406 * x - 1.5372 * y - 0.4986 * z,
            -0.9689 * x + 1.8758 * y + 0.0415 * z,
            0.0557 * x - 0.2040 * y + 1.0570 * z,
        ]
    }

    /// Largest linear sRGB channel of each pure tube primary at full drive (white at Y = 1 built from the
    /// primaries and the white point), times the exposure.
    fn primary_maxima(q: &Params) -> [f64; 3] {
        let col = |xy: [f32; 2]| {
            let (x, y) = (f64::from(xy[0]), f64::from(xy[1]));
            [x / y, 1.0, (1.0 - x - y) / y]
        };
        let cols = [col(q.tube_red_xy), col(q.tube_green_xy), col(q.tube_blue_xy)];
        let w = col(q.tube_white_xy);
        let det = |m: &[[f64; 3]; 3]| {
            m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
                + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
        };
        // Rows of the matrix are the XYZ components, columns the primaries; Cramer's rule for the scales.
        let m = |i: usize, j: usize| cols[j][i];
        let a = [
            [m(0, 0), m(0, 1), m(0, 2)],
            [m(1, 0), m(1, 1), m(1, 2)],
            [m(2, 0), m(2, 1), m(2, 2)],
        ];
        let d = det(&a);
        let mut out = [0.0; 3];
        for (k, o) in out.iter_mut().enumerate() {
            let mut b = a;
            for (row, wi) in b.iter_mut().zip(w) {
                row[k] = wi;
            }
            let s = det(&b) / d;
            let xyz = [cols[k][0] * s, cols[k][1] * s, cols[k][2] * s];
            let rgb = xyz_to_srgb(xyz);
            *o = rgb.iter().copied().fold(f64::MIN, f64::max) * f64::from(q.exposure);
        }
        out
    }

    /// Informational: the pure tube primaries that clip in linear sRGB at the preset exposure (the no-clip check
    /// covers white only). Prints the list; fails only if white itself were wrongly computed.
    #[test]
    fn clipped_primaries_are_reported_per_preset() {
        for p in lib().list() {
            let q = p.params();
            let m = primary_maxima(&q);
            let clipped: Vec<String> = ["red", "green", "blue"]
                .iter()
                .zip(m)
                .filter(|(_, v)| *v > 1.0 + 1e-3)
                .map(|(n, v)| format!("{n} {v:.3}"))
                .collect();
            eprintln!(
                "clipped primaries (linear sRGB, exposure {}): {:<16} {}",
                q.exposure,
                p.id,
                if clipped.is_empty() {
                    "none".into()
                } else {
                    clipped.join(", ")
                }
            );
            assert!(m.iter().all(|v| v.is_finite() && *v > 0.0), "{}", p.id);
        }
    }

    /// Preset 3: 9300 K + 27 MPCD (CRT.md, Japanese TV practice, not D93) with the exposure derived from its
    /// linear sRGB blue.
    #[test]
    fn kv_trinitron_white_is_9300k_plus_27_mpcd_with_exposure_below_0_811() {
        let q = lib().find("kv-trinitron-tv").unwrap().params();
        assert_eq!(q.tube_white_xy, [0.281, 0.311]);
        let blue = xy_to_srgb_max([0.281, 0.311]);
        assert!(
            (blue - 1.233).abs() < 1e-3 && (1.0 / blue - 0.811).abs() < 1e-3,
            "{blue}"
        );
        assert!(q.exposure <= 0.811 && f64::from(q.exposure) * blue <= 1.0 + 1e-3);
    }

    /// T-36b review: presets 1 and 2 use n = 0.5, which gives a peak to floor ratio of about 2.5.
    #[test]
    fn pro_monitor_spot_growth_has_a_peak_to_floor_ratio_near_2_5() {
        for id in ["pvm-20m4u", "bvm-20f1u"] {
            let q = lib().find(id).unwrap().params();
            assert_eq!(q.beam_growth_exponent, 0.5, "{id}");
            let g = SpotGrowth {
                fwhm_mid: f64::from(q.beam_fwhm_mid_mm),
                fwhm_peak: f64::from(q.beam_fwhm_peak_mm),
                n: f64::from(q.beam_growth_exponent),
            };
            let d0 = g.floor_sq_and_k().0.sqrt();
            let ratio = g.fwhm_peak / d0;
            assert!((2.0..3.0).contains(&ratio), "{id}: peak/d0 {ratio}");
        }
    }

    /// Largest linear Rec.709 channel of the white (x, y) at Y = 1.
    fn xy_to_srgb_max(xy: [f32; 2]) -> f64 {
        let (x, y) = (f64::from(xy[0]), f64::from(xy[1]));
        let (cx, cz) = (x / y, (1.0 - x - y) / y);
        let r = 3.2406 * cx - 1.5372 - 0.4986 * cz;
        let g = -0.9689 * cx + 1.8758 + 0.0415 * cz;
        let b = 0.0557 * cx - 0.2040 + 1.0570 * cz;
        r.max(g).max(b)
    }

    #[test]
    fn d93_whites_need_exposure_at_most_0_745() {
        let d93 = xy_to_srgb_max([0.2831, 0.2971]);
        assert!((1.0 / d93 - 0.7444).abs() < 5e-4, "{}", 1.0 / d93);
        for p in lib().list() {
            if p.params().tube_white_xy == [0.2831, 0.2971] {
                assert!(p.params().exposure <= 0.745, "{}", p.id);
            }
        }
    }

    /// Spot growth of every preset: the law keeps its own exponent (no raise to the zero-floor bound) and the
    /// floor d0^2 is not negative, through `crt_model::beam::SpotGrowth` (T-36b).
    #[test]
    fn spot_growth_triples_keep_a_non_negative_floor() {
        for p in lib().list() {
            let q = p.params();
            let g = SpotGrowth {
                fwhm_mid: f64::from(q.beam_fwhm_mid_mm),
                fwhm_peak: f64::from(q.beam_fwhm_peak_mm),
                n: f64::from(q.beam_growth_exponent),
            };
            assert!(
                (g.exponent() - g.n).abs() < 1e-12,
                "{}: n {} would be raised to {}",
                p.id,
                g.n,
                g.exponent()
            );
            let (d0_sq, k) = g.floor_sq_and_k();
            assert!(d0_sq >= 0.0 && k > 0.0, "{}: floor {d0_sq}, k {k}", p.id);
            assert!(g.fwhm(1.0) >= g.fwhm(0.1895), "{}", p.id);
        }
        // The bound of the T-36b notes for the default 0.45 -> 0.8 mm.
        let g = SpotGrowth {
            fwhm_mid: 0.45,
            fwhm_peak: 0.8,
            n: 0.34,
        };
        assert!(g.exponent() > 0.3458, "0.34 is below the bound for 0.45 -> 0.8");
        // The sourced Hitachi triple 0.45 / 0.70 with n = 0.27 is a valid zero-floor-safe monitor law.
        let h = SpotGrowth {
            fwhm_mid: 0.45,
            fwhm_peak: 0.70,
            n: 0.27,
        };
        assert!((h.exponent() - 0.27).abs() < 1e-12 && h.floor_sq_and_k().0 > 0.0);
    }

    #[test]
    fn amp_samples_of_every_preset_is_the_recommended_k() {
        let l = lib();
        let want = [16, 16, 16, 4, 16, 16, 4, 16, 4, 4];
        for (p, w) in in_file_order(&l).into_iter().zip(want) {
            let q = p.params();
            assert_eq!(q.amp_samples, p.recommended_amp_k(), "{}", p.id);
            assert_eq!(q.amp_samples, w, "{}: sigma {} px", p.id, amp_sigma_px(&q));
            assert!(p.provenance.contains_key("amp_samples"), "{}", p.id);
        }
        // The default (100 MHz, 5.37 MHz clock) is an ideal amplifier: K = 4, which is also the default value.
        assert_eq!(recommended_amp_k(&Params::default()), 4);
        assert_eq!(Params::default().amp_samples, crate::gpu::AMP_K as i32);
    }

    #[test]
    fn recommended_k_follows_the_blur_in_source_pixels() {
        let k = |bw: f32, clock: f32, ratio: f32| {
            let mut p = Params::default();
            assert!(p.set("amp_bandwidth_mhz", ParamValue::F32(bw)));
            assert!(p.set("amp_pixel_clock_mhz", ParamValue::F32(clock)));
            assert!(p.set("amp_fall_rise_ratio", ParamValue::F32(ratio)));
            (amp_sigma_px(&p), recommended_amp_k(&p))
        };
        // The T-33 follow-up points (5.37 MHz clock): sigma 0.142 / 0.089 / 0.047 / 0.024 px all need K = 16.
        for bw in [5.0, 8.0, 15.0, 30.0] {
            assert_eq!(k(bw, 5.37, 1.0).1, 16, "{bw} MHz");
        }
        let (s, kk) = k(100.0, 5.37, 1.0);
        assert!((s - 0.1325 * 5.37 / 100.0).abs() < 1e-4 && kk == 4);
        // The pixel clock matters: the same 100 MHz amplifier on a 25 MHz VGA clock blurs 0.033 px.
        assert_eq!(k(100.0, 25.175, 1.0).1, 16);
        // The gap between the ideal limit and the smallest measured sigma.
        let (s, kk) = k(50.0, 5.37, 1.0);
        assert!(s > AMP_SIGMA_IDEAL_PX && s < AMP_SIGMA_K16_PX && kk == 8, "{s}");
        // A slow fall counts (the stage uses the slower edge); a slow rise does not.
        assert_eq!(k(80.0, 5.37, 1.0).1, 4);
        assert_eq!(k(80.0, 5.37, 2.0).1, 8);
        assert_eq!(k(80.0, 5.37, 0.5).1, 4);
        assert_eq!(k(60.0, 5.37, 2.0).1, 16);
    }

    /// PHY-4 table, 1920 px wide image (1440 px high): px per triad within 10 % of the recorded values.
    #[test]
    fn px_per_triad_matches_the_phy4_table() {
        let want = [1.5, 1.5, 2.9, 1.0, 2.9, 4.4, 1.5, 4.0, 1.7, 1.3, 4.0];
        for (p, w) in in_file_order(&lib()).into_iter().zip(want) {
            let got = p.px_per_triad(HOST);
            assert!((got / w - 1.0).abs() <= 0.10, "{}: {got} against {w}", p.id);
        }
    }

    #[test]
    fn option_d_for_2560x1440_is_presets_3_5_6_8_11() {
        let l = lib();
        let number = |v: Vec<usize>| -> Vec<usize> {
            let mut n: Vec<usize> = v.iter().map(|&i| file_number(&l, i)).collect();
            n.sort();
            n
        };
        assert_eq!(number(l.option_d(HOST)), vec![3, 5, 6, 8, 11]);
        // The mask oracle with the PHY-4 triad counts gives the same set.
        let counts = [
            1245.0, 1287.0, 660.0, 1827.0, 660.0, 440.0, 1300.0, 480.0, 1157.0, 1443.0, 480.0,
        ];
        let oracle: Vec<u32> = option_d(
            &counts
                .iter()
                .enumerate()
                .map(|(i, c)| (i as u32 + 1, *c))
                .collect::<Vec<_>>(),
            1920.0,
            OPTION_D_THRESHOLD_PX_PER_TRIAD,
        );
        assert_eq!(oracle, vec![3, 5, 6, 8, 11]);
        // A 4K host resolves more of them, a 1080p host fewer.
        assert_eq!(l.option_d((3840, 2160)).len(), 5);
        assert_eq!(
            number(l.option_d((1920, 1080))),
            vec![6, 8, 11],
            "13 in TV, arcade and the 14 in RGB Trinitron only"
        );
    }

    #[test]
    fn host_note_labels_the_unresolvable_presets() {
        let l = lib();
        let files = in_file_order(&l);
        let noted: Vec<usize> = files
            .iter()
            .enumerate()
            .filter(|(_, p)| p.host_note(HOST) == Some(NOT_RESOLVABLE_NOTE))
            .map(|(i, _)| i + 1)
            .collect();
        // PLAN P-1: 1, 2, 4, 7, 9 and 10 (PHY-4 px per triad up to 1.7), plus nothing else.
        assert_eq!(noted, vec![1, 2, 4, 7, 9, 10]);
        assert_eq!(files[2].tier(HOST), Tier::C);
        assert_eq!(files[5].tier(HOST), Tier::B);
        // Presets 3 (2.96) and 5 (2.98) are offered by option D but tier C by the shader's 3 px threshold:
        // they set mask_tier = integrated and say so.
        for i in [2, 4] {
            let p = files[i];
            assert!(p.px_per_triad(HOST) > OPTION_D_THRESHOLD_PX_PER_TRIAD && p.px_per_triad(HOST) < 3.0);
            assert_eq!(p.params().mask_tier, MASK_TIER_INTEGRATED, "{}", p.id);
            assert_eq!(p.host_note(HOST), Some(INTEGRATED_NOTE), "{}", p.id);
        }
        // Everything else has the automatic tier, and no other preset carries the integrated note.
        for (i, p) in files.iter().enumerate() {
            if ![2, 4].contains(&i) {
                assert_ne!(p.params().mask_tier, MASK_TIER_INTEGRATED, "{}", p.id);
                assert_ne!(p.host_note(HOST), Some(INTEGRATED_NOTE), "{}", p.id);
            }
        }
    }

    #[test]
    fn option_d_reports_which_suggestions_need_the_integrated_tier() {
        let l = lib();
        let d = l.option_d_detail(HOST);
        let mut flags: Vec<(usize, bool)> = d
            .iter()
            .map(|s| (file_number(&l, s.index), s.needs_integrated))
            .collect();
        flags.sort();
        assert_eq!(flags, vec![(3, true), (5, true), (6, false), (8, false), (11, false)]);
        // The same list as the plain suggestions.
        assert_eq!(l.option_d(HOST), d.iter().map(|s| s.index).collect::<Vec<_>>());
        // Every suggestion that needs the integrated tier sets it (else its mask would be averaged away),
        // and the note of a preset with the automatic tier in that range stays "not resolvable".
        for s in &d {
            let p = &l.list()[s.index];
            assert_eq!(s.needs_integrated, p.needs_integrated_tier(HOST));
            if s.needs_integrated {
                assert_eq!(p.params().mask_tier, MASK_TIER_INTEGRATED, "{}", p.id);
            }
        }
        let mut auto = in_file_order(&l)[2].clone();
        auto.values.retain(|(id, _)| *id != "mask_tier");
        assert_eq!(auto.host_note(HOST), Some(NOT_RESOLVABLE_NOTE));
        // A 4K host resolves from 3 px per triad: nothing needs the integrated tier there.
        assert!(l.option_d_detail((3840, 2160)).iter().all(|s| !s.needs_integrated));
    }

    #[test]
    fn saved_preset_round_trips_to_identical_params() {
        let l = lib();
        let dir = std::env::temp_dir().join(format!("phoxium-presets-save-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        // Every shipped preset, with edits of every value kind on top.
        for base in l.list() {
            let mut cur = base.params();
            assert!(cur.set("exposure", ParamValue::F32(0.6123)));
            assert!(cur.set("gun_white_balance", ParamValue::Bool(true)));
            assert!(cur.set("tube_red_xy", ParamValue::Vec2([0.64, 0.33])));
            assert!(cur.set("line_multiplier", ParamValue::I32(2)));
            assert!(cur.set("mask_tier", ParamValue::Enum(2)));
            let saved = Preset::from_params(&format!("my-{}", base.id), "My preset", &cur).unwrap();
            assert!(saved
                .provenance
                .values()
                .all(|p| p.source == "user" && p.tag == Confidence::Estimate));
            let path = saved.save(&dir).unwrap();
            let text = fs::read_to_string(&path).unwrap();
            let back = Preset::parse(&path.display().to_string(), &text, Origin::User(path.clone()))
                .unwrap_or_else(|e| panic!("{e}\n{text}"));
            assert_eq!(back.params(), cur, "{}\n{text}", base.id);
            assert!(back.warnings.is_empty(), "{:?}", back.warnings);
            assert_eq!((back.id.as_str(), back.name.as_str()), (saved.id.as_str(), "My preset"));
            // The file shows plain decimals, enums by name, and the schema of the shipped files.
            assert!(
                text.contains("schema = 1") && text.contains("mask_tier = \"prefiltered\""),
                "{text}"
            );
            assert!(text.contains("exposure = 0.6123"), "{text}");
            assert!(text.contains("E: user"), "{text}");
        }
        // The saved files load as user presets through the library, next to the shipped ones.
        let lib2 = Library::load(Some(&dir));
        assert!(lib2.warnings.is_empty(), "{:?}", lib2.warnings);
        assert_eq!(lib2.list().len(), 22);
        // A shipped preset written back unchanged also round-trips.
        let kv = l.find("kv-trinitron-tv").unwrap();
        let again = Preset::parse("kv.toml", &kv.to_toml(), Origin::Embedded).unwrap();
        assert_eq!(again.params(), kv.params());
        assert_eq!(again.provenance, kv.provenance);
        // Invalid ids are refused.
        assert!(Preset::from_params("Bad Id", "n", &Params::default()).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    /// A huge or binary file in the presets folder is skipped with a warning (never read whole); the good file next
    /// to it still loads.
    #[test]
    fn oversized_or_binary_user_files_are_skipped() {
        let dir = std::env::temp_dir().join(format!("phoxium-presets-big-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.toml"), sample("")).unwrap();
        fs::write(dir.join("big.toml"), "#".repeat(MAX_USER_PRESET_BYTES as usize + 1)).unwrap();
        fs::write(dir.join("bin.toml"), [0xFFu8, 0xFE, 0x00]).unwrap();
        let l = Library::load(Some(&dir));
        assert!(l.find("x").is_some(), "the good file loads");
        assert_eq!(l.list().len(), 12);
        assert!(
            l.warnings
                .iter()
                .any(|w| w.contains("big.toml") && w.contains("larger than 256 KB")),
            "{:?}",
            l.warnings
        );
        assert!(
            l.warnings.iter().any(|w| w.contains("bin.toml") && w.contains("UTF-8")),
            "{:?}",
            l.warnings
        );
        assert_eq!(
            read_bounded(&dir.join("a.toml"), 4).unwrap_err(),
            "larger than 0 KB, skipped"
        );
        assert!(read_bounded(&dir.join("missing.toml"), 1024).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_user_files_with_one_id_warn() {
        let dir = std::env::temp_dir().join(format!("phoxium-presets-dup-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.toml"), sample("")).unwrap();
        fs::write(
            dir.join("b.toml"),
            sample("").replace("exposure = 0.5", "exposure = 0.9"),
        )
        .unwrap();
        let l = Library::load(Some(&dir));
        assert_eq!(l.list().len(), 12);
        assert_eq!(l.find("x").unwrap().params().exposure, 0.9, "the later file wins");
        assert_eq!(l.warnings.len(), 1, "{:?}", l.warnings);
        assert!(
            l.warnings[0].contains("b.toml") && l.warnings[0].contains("a.toml") && l.warnings[0].contains("'x'"),
            "{:?}",
            l.warnings
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn diff_against_a_preset_round_trips() {
        let l = lib();
        for p in l.list() {
            assert!(p.diff(&p.params()).is_empty(), "{}", p.id);
            let mut cur = p.params();
            assert!(cur.set("exposure", ParamValue::F32(0.6)));
            assert!(cur.set("beam_tail_weight", ParamValue::F32(0.05)));
            assert!(cur.set("gun_white_balance", ParamValue::Bool(true)));
            assert!(cur.set("tube_red_xy", ParamValue::Vec2([0.64, 0.33])));
            let d = p.diff(&cur);
            assert!(d.len() <= 4 && d.contains_key("beam_tail_weight"), "{}: {d:?}", p.id);
            let (back, warn) = p.with_overrides(&d);
            assert!(warn.is_empty());
            assert_eq!(back, cur, "{}", p.id);
            // Against the defaults instead, the preset keys appear.
            let all = diff_overrides(&Params::default(), &p.params());
            for (id, _) in &p.values {
                let default = PARAMS_META.iter().find(|m| m.id == *id).unwrap().default;
                assert_eq!(all.contains_key(*id), p.params().get(id) != Some(default));
            }
        }
    }

    #[test]
    fn next_and_previous_cycle() {
        let l = lib();
        let ids: Vec<String> = l.list().iter().map(|p| p.id.clone()).collect();
        let mut cur = None;
        let mut seen = Vec::new();
        for _ in 0..11 {
            let n = l.next(cur).unwrap();
            seen.push(n.id.clone());
            cur = Some(n.id.as_str());
        }
        assert_eq!(seen, ids);
        assert_eq!(l.next(cur).unwrap().id, ids[0], "wraps");
        assert_eq!(l.previous(Some(&ids[0])).unwrap().id, ids[10], "wraps back");
        assert_eq!(l.previous(Some(&ids[4])).unwrap().id, ids[3]);
        assert_eq!(l.previous(None).unwrap().id, ids[10]);
        assert_eq!(l.next(Some("unknown")).unwrap().id, ids[0]);
        assert!(Library::default().next(None).is_none());
        assert!(Library::default().previous(None).is_none());
    }

    #[test]
    fn unknown_id_error_names_file_and_id() {
        let e = Preset::parse("my.toml", &sample("no_such_parameter = 1.0"), Origin::Embedded).unwrap_err();
        assert!(
            e.to_string().contains("my.toml") && e.to_string().contains("no_such_parameter"),
            "{e}"
        );
    }

    #[test]
    fn type_enum_schema_and_provenance_errors() {
        let parse = |t: &str| Preset::parse("f.toml", t, Origin::Embedded);
        let e = parse(&sample("mask_pitch_mm = \"wide\"")).unwrap_err();
        assert!(e.message.contains("mask_pitch_mm") && e.message.contains("type"), "{e}");
        let e = parse(&sample("mask_type = \"hexagon\"")).unwrap_err();
        assert!(e.message.contains("mask_type") && e.message.contains("hexagon"), "{e}");
        let e = parse(&sample("tube_red_xy = [0.1, 0.2, 0.3]")).unwrap_err();
        assert!(e.message.contains("tube_red_xy"), "{e}");
        let e = parse(&sample("").replace("schema = 1", "schema = 2")).unwrap_err();
        assert!(e.message.contains("schema version 2"), "{e}");
        let e = parse(&sample("").replace("schema = 1\n", "")).unwrap_err();
        assert!(e.message.contains("schema"), "{e}");
        let e = parse(&sample("mask_pitch_mm = 0.3")).unwrap_err();
        assert!(
            e.message.contains("mask_pitch_mm") && e.message.contains("provenance"),
            "{e}"
        );
        let e = parse(&sample("").replace("E: test", "Q: test")).unwrap_err();
        assert!(e.message.contains("exposure"), "{e}");
        let e = parse(&sample("").replace("[provenance]", "[provenance]\nghost = \"E: x\"")).unwrap_err();
        assert!(e.message.contains("ghost"), "{e}");
        let e = parse(&sample("").replace("schema = 1", "schema = 1\nextra = 1")).unwrap_err();
        assert!(e.message.contains("unknown"), "{e}");
        // A valid file parses; an enum is given by name.
        let p = parse(&sample("mask_type = \"slot_mask\"")).unwrap_err();
        assert!(p.message.contains("mask_type"), "no provenance for mask_type");
        let ok = sample("mask_type = \"slot_mask\"")
            .replace("exposure = \"E: test\"", "exposure = \"E: test\"\nmask_type = \"S: t\"");
        let p = parse(&ok).unwrap();
        assert_eq!(p.params().mask_type, crate::params::MASK_TYPE_SLOT_MASK);
        assert_eq!(p.params().exposure, 0.5);
    }

    #[test]
    fn out_of_range_is_a_warning_and_the_value_is_kept() {
        let t = sample("").replace("exposure = 0.5", "exposure = 50.0");
        let p = Preset::parse("hi.toml", &t, Origin::Embedded).unwrap();
        assert_eq!(p.warnings.len(), 1);
        assert!(p.warnings[0].contains("hi.toml") && p.warnings[0].contains("exposure"));
        assert_eq!(p.params().exposure, 50.0);
    }

    /// R-05: a value outside the hard range is clamped with one warning naming the file and the key, the preset
    /// stays usable, and it round-trips through its file without a new warning.
    #[test]
    fn out_of_hard_range_values_are_clamped_with_a_warning() {
        let extra = "amp_samples = 100000\ntube_aspect = 0.0\ntube_visible_height_mm = -5.0\n";
        let prov =
            "exposure = \"E: test\"\namp_samples = \"E: t\"\ntube_aspect = \"E: t\"\ntube_visible_height_mm = \"E: t\"";
        let t = sample(extra).replace("exposure = \"E: test\"", prov);
        let p = Preset::parse("bad.toml", &t, Origin::Embedded).unwrap();
        assert_eq!(p.warnings.len(), 3, "{:?}", p.warnings);
        for key in ["amp_samples", "tube_aspect", "tube_visible_height_mm"] {
            assert!(
                p.warnings
                    .iter()
                    .any(|w| w.starts_with("bad.toml: ") && w.contains(key) && w.contains("valid range")),
                "{key}: {:?}",
                p.warnings
            );
        }
        let q = p.params();
        assert_eq!(
            (q.amp_samples, q.tube_aspect, q.tube_visible_height_mm),
            (64, 0.25, 10.0)
        );
        assert!(host_px_per_mm(&q, HOST) > 0.0, "a tube that can be placed");
        // Written back, the clamped values are valid: only beyond the slider (soft range notes), no clamp.
        let back = Preset::parse("back.toml", &p.to_toml(), Origin::Embedded).unwrap();
        assert!(
            back.warnings
                .iter()
                .all(|w| w.contains("soft range") && !w.contains("valid range")),
            "{:?}",
            back.warnings
        );
        assert_eq!(back.params(), q);
        // The library keeps the file and reports each warning once.
        let mut lib = Library::default();
        lib.add(Ok(p));
        assert_eq!(lib.list().len(), 1);
        assert_eq!(lib.warnings.len(), 3);
        crate::params::clear_notices();
    }

    /// A non-finite number in a file is dropped (the default stays) with a warning; the file stays usable.
    #[test]
    fn non_finite_values_in_a_file_are_dropped_with_a_warning() {
        for bad in ["nan", "inf", "-inf"] {
            let t = sample("").replace("exposure = 0.5", &format!("exposure = {bad}"));
            let p = Preset::parse("nan.toml", &t, Origin::Embedded).unwrap_or_else(|e| panic!("{bad}: {e}"));
            assert_eq!(p.warnings.len(), 1, "{:?}", p.warnings);
            assert!(p.warnings[0].contains("nan.toml") && p.warnings[0].contains("exposure"));
            assert!(p.warnings[0].contains("not a finite number"));
            assert_eq!(p.params().exposure, Params::default().exposure);
            assert!(p.values.is_empty() && p.provenance.is_empty());
            let back = Preset::parse("back.toml", &p.to_toml(), Origin::Embedded).unwrap();
            assert_eq!(back.params(), p.params());
        }
        let v = sample("tube_red_xy = [0.6, nan]").replace(
            "exposure = \"E: test\"",
            "exposure = \"E: test\"\ntube_red_xy = \"E: t\"",
        );
        let p = Preset::parse("v.toml", &v, Origin::Embedded).unwrap();
        assert_eq!(p.params().tube_red_xy, Params::default().tube_red_xy);
        assert_eq!(p.params().exposure, 0.5);
        crate::params::clear_notices();
    }

    /// Halation and glare weights over 1 together: the later key (file order is id order) yields, so the
    /// stored preset keeps the energy and applies the same way every time.
    #[test]
    fn preset_optics_weights_are_kept_within_the_energy_rule() {
        let extra = "optics_halation_weight = 0.8\noptics_glare_weight = 0.8\n";
        let prov = "exposure = \"E: test\"\noptics_halation_weight = \"E: t\"\noptics_glare_weight = \"E: t\"";
        let p = Preset::parse(
            "o.toml",
            &sample(extra).replace("exposure = \"E: test\"", prov),
            Origin::Embedded,
        )
        .unwrap();
        let q = p.params();
        assert_eq!(q.optics_glare_weight, 0.8);
        assert_eq!(q.optics_halation_weight, 1.0 - 0.8);
        assert!(q.optics_glare_weight + q.optics_halation_weight <= 1.0);
        // The glare weight is beyond its soft range (a warning, kept); the halation weight is lowered.
        assert_eq!(p.warnings.len(), 2, "{:?}", p.warnings);
        assert!(p
            .warnings
            .iter()
            .any(|w| w.contains("optics_glare_weight") && w.contains("soft range")));
        assert!(p
            .warnings
            .iter()
            .any(|w| w.contains("optics_halation_weight") && w.contains("sum above 1")));
        assert_eq!(
            Preset::parse("b.toml", &p.to_toml(), Origin::Embedded)
                .unwrap()
                .params(),
            q
        );
        crate::params::clear_notices();
    }

    /// The settings overrides through the checked path: 0 for a tube size is clamped with a warning (never an
    /// empty tube), NaN keeps the value, unknown ids and malformed values are skipped; all name the origin.
    #[test]
    fn checked_overrides_clamp_or_skip_with_a_warning_naming_the_origin() {
        let mut o = BTreeMap::new();
        o.insert("tube_visible_height_mm".to_string(), toml::Value::Float(0.0));
        o.insert("exposure".to_string(), toml::Value::Float(f64::NAN));
        o.insert("no_such".to_string(), toml::Value::Float(1.0));
        o.insert("mask_type".to_string(), toml::Value::Integer(99));
        o.insert("gun_gamma".to_string(), toml::Value::String("x".into()));
        o.insert("tube_aspect".to_string(), toml::Value::Float(1.6));
        let mut p = Params::default();
        let w = apply_overrides_checked(&mut p, &o, "settings.toml");
        assert_eq!(w.len(), 5, "{w:?}");
        assert!(w.iter().all(|m| m.starts_with("settings.toml: ")), "{w:?}");
        assert_eq!(p.tube_visible_height_mm, 10.0);
        assert_eq!(p.tube_aspect, 1.6);
        assert_eq!(p.exposure, Params::default().exposure);
        assert_eq!(p.mask_type, Params::default().mask_type);
        assert!(w
            .iter()
            .any(|m| m.contains("tube_visible_height_mm") && m.contains("valid range")));
        assert!(w
            .iter()
            .any(|m| m.contains("mask_type") && m.contains("not one of the values")));
        assert!(crate::params::notices()
            .iter()
            .any(|n| n.contains("tube_visible_height_mm")));
        // `with_overrides` uses the same path.
        let lib = lib();
        let (q, w) = lib.list()[0].with_overrides(&o);
        assert_eq!((q.tube_visible_height_mm, w.len()), (10.0, 5));
        crate::params::clear_notices();
    }

    #[test]
    fn user_directory_overrides_by_id_and_skips_broken_files() {
        let dir = std::env::temp_dir().join(format!("phoxium-presets-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let mine = sample("")
            .replace("id = \"x\"", "id = \"pvm-20m4u\"")
            .replace("exposure = 0.5", "exposure = 0.9");
        fs::write(dir.join("a.toml"), mine).unwrap();
        fs::write(dir.join("b.toml"), sample("")).unwrap();
        fs::write(dir.join("broken.toml"), sample("bogus_id = 1")).unwrap();
        fs::write(dir.join("note.txt"), "ignored").unwrap();
        let l = Library::load(Some(&dir));
        assert_eq!(l.list().len(), 12);
        let p = l.find("pvm-20m4u").unwrap();
        assert!(matches!(p.origin, Origin::User(_)));
        assert_eq!(p.params().exposure, 0.9);
        // The override is a user preset: it leaves the shipped group for the user group (same name "X" as the
        // other user file, so the id breaks the tie).
        assert_eq!(l.list()[10].id, "pvm-20m4u");
        assert_eq!(l.list()[11].id, "x");
        assert_eq!(l.warnings.len(), 1);
        assert!(l.warnings[0].contains("broken.toml") && l.warnings[0].contains("bogus_id"));
        assert_eq!(Library::load(Some(&dir.join("missing"))).list().len(), 11);
        assert_eq!(user_dir(Path::new("C:\\a")), Path::new("C:\\a").join("presets"));
        let _ = fs::remove_dir_all(&dir);
    }

    fn user_preset(id: &str, name: &str) -> String {
        sample("")
            .replace("id = \"x\"", &format!("id = \"{id}\""))
            .replace("name = \"X\"", &format!("name = \"{name}\""))
    }

    /// The menu order: the shipped presets sorted by name, then a break, then the user presets sorted by name on
    /// their own; case and the id do not decide unless the names tie.
    #[test]
    fn menu_order_is_shipped_then_user_each_sorted_by_name() {
        let dir = std::env::temp_dir().join(format!("phoxium-presets-order-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // Names that sort before and after every shipped name, in a case mix, and one that replaces a shipped id.
        fs::write(dir.join("1.toml"), user_preset("zeta", "zeta tube")).unwrap();
        fs::write(dir.join("2.toml"), user_preset("alpha", "Alpha tube")).unwrap();
        fs::write(dir.join("3.toml"), user_preset("mid", "alpha tube")).unwrap();
        fs::write(dir.join("4.toml"), user_preset("tv-13in", "A my own 13 in")).unwrap();
        let l = Library::load(Some(&dir));
        assert!(l.warnings.is_empty(), "{:?}", l.warnings);
        let ids: Vec<&str> = l.list().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids.len(), 11 - 1 + 4);
        let shipped = 10;
        assert!(
            !ids[..shipped].contains(&"tv-13in"),
            "the override left the shipped group"
        );
        // The user group: the override ("A my own..."), then the two "alpha tube" (tie by exact text, then
        // lower case after capitals), then zeta.
        assert_eq!(&ids[shipped..], ["tv-13in", "alpha", "mid", "zeta"]);
        let embedded: Vec<&str> = l.list()[..shipped].iter().map(|p| p.name.as_str()).collect();
        let mut sorted = embedded.clone();
        sorted.sort_by(|a, b| name_order(a, b));
        assert_eq!(embedded, sorted);
        assert!(l.list()[..shipped].iter().all(|p| !p.is_user()));
        assert!(l.list()[shipped..].iter().all(Preset::is_user));
        assert_eq!(l.user_start(), Some(shipped));
        assert_eq!(group_break(l.list().iter().map(Preset::is_user)), Some(shipped));
        // A list with one group only has no break.
        assert_eq!(group_break([false, false]), None);
        assert_eq!(group_break([true, true]), None);
        assert_eq!(group_break([false, true, true]), Some(1));
        assert_eq!(group_break(std::iter::empty()), None);
        let _ = fs::remove_dir_all(&dir);
    }

    /// The hotkey cycling follows the menu order: shipped sorted, then user sorted, wrapping at both ends.
    #[test]
    fn next_and_previous_follow_the_menu_order_across_the_groups() {
        let dir = std::env::temp_dir().join(format!("phoxium-presets-cycle-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("a.toml"), user_preset("aaa", "Aaa first")).unwrap();
        fs::write(dir.join("b.toml"), user_preset("bbb", "Bbb second")).unwrap();
        let l = Library::load(Some(&dir));
        let ids: Vec<String> = l.list().iter().map(|p| p.id.clone()).collect();
        assert_eq!(
            &ids[11..],
            ["aaa", "bbb"],
            "user presets after every shipped one, even 'Aaa'"
        );
        let mut cur = None;
        let mut seen = Vec::new();
        for _ in 0..ids.len() {
            let n = l.next(cur).unwrap();
            seen.push(n.id.clone());
            cur = Some(n.id.as_str());
        }
        assert_eq!(seen, ids);
        assert_eq!(
            l.next(Some("bbb")).unwrap().id,
            ids[0],
            "wraps from the last user preset to the first shipped"
        );
        assert_eq!(l.previous(Some(&ids[0])).unwrap().id, "bbb", "and back");
        assert_eq!(
            l.previous(Some("aaa")).unwrap().id,
            ids[10],
            "the last shipped precedes the first user preset"
        );
        assert_eq!(l.next(Some(&ids[10])).unwrap().id, "aaa");
        let _ = fs::remove_dir_all(&dir);
    }
    /// Viewable diagonal of the preset tube (mm).
    fn diagonal_mm(q: &Params) -> f64 {
        let h = f64::from(q.tube_visible_height_mm);
        h.hypot(h * f64::from(q.tube_aspect))
    }

    /// T-64: the faceplate radius of each preset gives the CRT.md corner sagitta of its tube class, checked with
    /// the `crt_model::geometry` oracle: spherical 1R (R = 1.767 diagonals) 7.2 % of the diagonal, 1.5R 4.8 %;
    /// the cylindrical tubes lie in the patent range 1.33 to 1.75 x 1R (Trinitron) or the flat-face inner radii
    /// of CRT.md (2300 to 2500 mm).
    #[test]
    fn faceplate_radius_gives_the_crt_md_sagitta() {
        use crt_model::geometry::sagitta_mm;
        let l = lib();
        // (id, R / diagonal, corner sagitta / diagonal): CRT.md Faceplate curvature table.
        let spherical = [
            ("slot-tv-26in", 1.767, 0.072),
            ("tv-13in", 1.767, 0.072),
            ("arcade-19in", 1.767, 0.072),
            ("cromaclear-17in", 1.5 * 1.767, 0.048),
            ("vga-15in", 1.5 * 1.767, 0.048),
            ("delta-17in", 1.5 * 1.767, 0.048),
        ];
        for (id, ratio, sag) in spherical {
            let q = l.find(id).unwrap().params();
            assert_eq!(
                q.geometry_curvature,
                crate::params::GEOMETRY_CURVATURE_SPHERICAL,
                "{id}"
            );
            let (d, r) = (diagonal_mm(&q), f64::from(q.geometry_radius_mm));
            assert!((r / d - ratio).abs() < 0.002, "{id}: R/D {}", r / d);
            let s = sagitta_mm(r, d / 2.0) / d;
            assert!((s - sag).abs() < 0.0006, "{id}: corner sagitta {s} of the diagonal");
        }
        // Hand check, 26 in: R 1166 mm, corner sagitta about 0.072 x 660 = 47.6 mm.
        let q = l.find("slot-tv-26in").unwrap().params();
        assert!((sagitta_mm(f64::from(q.geometry_radius_mm), 330.0) - 47.6).abs() < 0.3);
        for id in ["pvm-20m4u", "bvm-20f1u", "kv-trinitron-tv"] {
            let q = l.find(id).unwrap().params();
            assert_eq!(
                q.geometry_curvature,
                crate::params::GEOMETRY_CURVATURE_CYLINDRICAL,
                "{id}"
            );
            let (d, r) = (diagonal_mm(&q), f64::from(q.geometry_radius_mm));
            let ratio = r / (1.767 * d);
            assert!(
                (1.33..=1.75).contains(&ratio),
                "{id}: {ratio} x 1R outside the patent range"
            );
            // Horizontal edge sagitta stays below the 1R corner value 7.2 % of the diagonal.
            let w = f64::from(q.tube_visible_height_mm) * f64::from(q.tube_aspect);
            assert!(sagitta_mm(r, w / 2.0) / d < 0.072, "{id}");
        }
        let q = l.find("kv-trinitron-tv").unwrap().params();
        assert!((1594.0..=2100.0).contains(&f64::from(q.geometry_radius_mm)));
        let q = l.find("gdm-f520").unwrap().params();
        assert_eq!(q.geometry_curvature, crate::params::GEOMETRY_CURVATURE_CYLINDRICAL);
        assert!((2300.0..=2500.0).contains(&f64::from(q.geometry_radius_mm)));
    }

    // T-87 (audit m5): the confidence tags must be honest and the loader data must enforce it.

    const WEAK_WORDS: [&str; 6] = ["estimate", "borrowed", "weak", "sibling", "fitted", "chosen"];

    fn strength(c: Confidence) -> u8 {
        match c {
            Confidence::Sourced => 3,
            Confidence::Derived | Confidence::Known => 2,
            Confidence::Estimate => 1,
        }
    }

    /// A recognisable reference: patent number, URL or DOI, author and year, a standard id, or CRT.md.
    fn has_reference(s: &str) -> bool {
        let b = s.as_bytes();
        let digits_after = |p: usize| b.get(p).is_some_and(|c| c.is_ascii_digit());
        let patent = s.match_indices("US ").any(|(i, _)| digits_after(i + 3));
        let author_year = s.match_indices(|c: char| c.is_ascii_digit()).any(|(i, _)| {
            i >= 2
                && s.is_char_boundary(i + 4)
                && s[i..i + 4].chars().all(|c| c.is_ascii_digit())
                && (s[i - 1..i] == *" " || s[i - 1..i] == *"(")
                && s[..i]
                    .trim_end_matches([' ', '('])
                    .chars()
                    .last()
                    .is_some_and(|c| c.is_alphabetic())
                && ["19", "20"].contains(&&s[i..i + 2])
        });
        patent
            || author_year
            || [
                "http://", "https://", "doi", "BT.1886", "BT.709", "BT.601", "SMPTE", "EBU", "ITU-R", "CRT.md",
            ]
            .iter()
            .any(|k| s.contains(k))
    }

    fn check_entry(what: &str, tag: Confidence, source: &str, bad: &mut Vec<String>) {
        if source.trim().is_empty() {
            bad.push(format!("{what}: empty source"));
        }
        if matches!(tag, Confidence::Sourced | Confidence::Derived) {
            let low = source.to_lowercase();
            if let Some(w) = WEAK_WORDS.iter().find(|w| low.contains(**w)) {
                bad.push(format!("{what}: {} with the word '{w}' in its source", tag.tag()));
            }
        }
        if tag == Confidence::Sourced && !has_reference(source) {
            bad.push(format!("{what}: S without a recognisable reference"));
        }
    }

    #[test]
    fn parameter_tags_are_honest() {
        let mut bad = Vec::new();
        for m in PARAMS_META.iter().filter(|m| m.stage != "_test") {
            check_entry(&format!("param {}", m.id), m.confidence, m.source, &mut bad);
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }

    /// A name Windows reserves for a device cannot be a file name (`con.toml` is the console): its id gets a suffix.
    #[test]
    fn reserved_device_names_get_a_suffix() {
        for (name, id) in [
            ("Con", "con-preset"),
            ("NUL", "nul-preset"),
            ("com1", "com1-preset"),
            ("LPT9", "lpt9-preset"),
            ("com0", "com0"),
            ("com", "com"),
            ("console", "console"),
            ("My Con", "my-con"),
            // The id `default` is the wear map of the no-preset state.
            ("Default", "default-preset"),
            ("My Default", "my-default"),
        ] {
            assert_eq!(preset_id_for(name).as_deref(), Some(id), "{name}");
        }
        assert!(is_valid_id("con-preset"));
    }

    /// "Update" keeps the label, the notes and the provenance of the values that did not change, and gives the
    /// moved ones the provenance `E: user`.
    #[test]
    fn update_keeps_the_provenance_of_unchanged_values() {
        let base = Params {
            exposure: 1.5,
            tube_aspect: 1.0,
            ..Params::default()
        };
        let mut old = Preset::from_params("mine", "Mine", &base).unwrap();
        old.label = "hand written".to_string();
        old.notes = "from the service manual".to_string();
        old.provenance.insert(
            "exposure".to_string(),
            Provenance {
                tag: Confidence::Sourced,
                source: "service manual p. 4".to_string(),
            },
        );
        let mut moved = base;
        moved.tube_aspect = 1.2;
        let new = old.updated_with(&moved).unwrap();
        assert_eq!(
            (new.label.as_str(), new.notes.as_str()),
            ("hand written", "from the service manual")
        );
        assert_eq!(new.provenance["exposure"].source, "service manual p. 4");
        assert_eq!(new.provenance["tube_aspect"].source, "user");
        assert!(new
            .values
            .iter()
            .any(|(i, v)| *i == "tube_aspect" && *v == ParamValue::F32(1.2)));
    }
    #[test]
    fn preset_tags_are_honest_and_not_stronger_than_the_parameter_without_a_new_source() {
        let mut bad = Vec::new();
        for p in lib().list() {
            for (id, pv) in &p.provenance {
                check_entry(&format!("preset {} {id}", p.id), pv.tag, &pv.source, &mut bad);
                let m = meta(id).unwrap();
                if strength(pv.tag) > strength(m.confidence) && pv.source == m.source {
                    bad.push(format!(
                        "preset {} {id}: stronger than the parameter with the same source",
                        p.id
                    ));
                }
            }
        }
        assert!(bad.is_empty(), "{}", bad.join("\n"));
    }
    /// T-64: persistence is on for every preset with the Kuhn P22 constants (tail strength 1), and the 60 Hz frame
    /// energy ratios of the oracle are the CRT.md table (green 5.36 %, blue 4.72 %); ABL is on exactly for the
    /// consumer TV presets with the sourced RCA 1.4 mA threshold; raster breathing and saturation keep their
    /// defaults; mask_tier_blend stays the parameter default (D-15).
    #[test]
    fn m4_values_follow_the_recorded_policies() {
        use crt_model::phosphor::{KUHN_BLUE, KUHN_GREEN};
        let t = crt_model::units::frame_period_ms(60.0);
        assert!((KUHN_GREEN.frame_energy_ratios(t)[0] * 100.0 - 5.36).abs() < 0.01);
        assert!((KUHN_BLUE.frame_energy_ratios(t)[0] * 100.0 - 4.72).abs() < 0.01);
        let d = Params::default();
        for p in lib().list() {
            let q = p.params();
            assert!(q.phosphor_persistence, "{}", p.id);
            assert_eq!(q.phosphor_tail_strength_rgb, [1.0; 3], "{}", p.id);
            // Half the trail in every preset (owner decision 2026-11-21, QUESTIONS PHY-18).
            assert_eq!(q.phosphor_persistence_blend, 0.5, "{}", p.id);
            let tv = ["kv-trinitron-tv", "kv-trinitron-rgb", "slot-tv-26in", "tv-13in"].contains(&p.id.as_str());
            assert_eq!(q.abl_enable, tv, "{}", p.id);
            if tv {
                assert_eq!(q.abl_threshold_ma, 1.4, "{}", p.id);
            }
            assert_eq!(q.abl_breathing, d.abl_breathing, "{}", p.id);
            assert_eq!(q.phosphor_saturation, d.phosphor_saturation, "{}", p.id);
            assert_eq!(q.mask_tier_blend, d.mask_tier_blend, "{}", p.id);
            assert_ne!(q.geometry_curvature, crate::params::GEOMETRY_CURVATURE_FLAT, "{}", p.id);
            for k in [
                "geometry_curvature",
                "geometry_radius_mm",
                "phosphor_persistence",
                "phosphor_persistence_blend",
            ] {
                assert!(
                    p.values.iter().any(|(id, _)| *id == k) && p.provenance.contains_key(k),
                    "{}: {k}",
                    p.id
                );
            }
        }
    }
}
