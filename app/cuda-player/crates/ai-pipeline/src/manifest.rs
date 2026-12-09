use crate::error::{AiError, Result};
use cuda_types::{models_dir, models_dir_candidates, TensorDtype};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChannelOrder {
    #[default]
    Rgb,
    Bgr,
}

impl ChannelOrder {
    pub fn from_str_lossy(s: &str) -> Self {
        if s.trim().eq_ignore_ascii_case("bgr") {
            Self::Bgr
        } else {
            Self::Rgb
        }
    }

    pub fn is_bgr(self) -> bool {
        matches!(self, Self::Bgr)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RifeInputLayout {
    #[default]
    Auto,
    Concat6Ch,
    Two3Ch,
}

#[derive(Debug, Clone, Default)]
pub struct ModelManifestEntry {
    pub file: Option<String>,
    pub dtype: Option<TensorDtype>,
    pub channel_order: Option<ChannelOrder>,
    pub scale: Option<u32>,
    pub align_multiple: Option<u32>,
    pub rife_layout: RifeInputLayout,
    pub recommended_ep: Option<String>,
    pub value_range: Option<[f32; 2]>,
    pub input_names: Vec<String>,
    pub output_names: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct ModelsManifest {
    pub sr: Option<ModelManifestEntry>,
    pub rife: Option<ModelManifestEntry>,
    pub raw: Option<Value>,
    pub base_dir: Option<PathBuf>,
}

impl ModelsManifest {
    /// Loads `manifest.json` from the active models directory (or candidate directories) if present.
    /// Returns `Ok(ModelsManifest::default())` when no manifest file exists yet.
    pub fn load_default() -> Result<Self> {
        let mut checked = Vec::new();
        for dir in std::iter::once(models_dir()).chain(models_dir_candidates()) {
            if checked.iter().any(|p| p == &dir) {
                continue;
            }
            let candidate = dir.join("manifest.json");
            if candidate.is_file() {
                return Self::load_from(&candidate);
            }
            checked.push(dir);
        }
        Ok(Self::default())
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)?;
        let val: Value = serde_json::from_str(&text).map_err(|e| AiError::Manifest {
            path: path.display().to_string(),
            message: e.to_string(),
        })?;
        let mut manifest = Self::from_json(val);
        manifest.base_dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(Path::to_path_buf);
        Ok(manifest)
    }

    /// Parses a manifest JSON object flexibly across potential field-naming conventions
    /// (top-level keys like `"sr"` / `"sr_2x"` / `"rife"` / `"rife_2x"`, or `"models"` map/array).
    pub fn from_json(val: Value) -> Self {
        let mut manifest = Self {
            sr: None,
            rife: None,
            raw: Some(val.clone()),
            base_dir: None,
        };

        if let Some(sr_val) = find_model_section(&val, &["sr", "sr_2x", "super_resolution", "span"])
        {
            manifest.sr = Some(parse_entry(sr_val));
        }
        if let Some(rife_val) =
            find_model_section(&val, &["rife", "rife_2x", "interpolation", "framegen"])
        {
            manifest.rife = Some(parse_entry(rife_val));
        }

        // Also support {"models": [ {"role": "sr", ...}, ... ]} or {"models": {"sr_2x.onnx": {...}}}
        if let Some(models) = val.get("models") {
            if let Some(arr) = models.as_array() {
                for item in arr {
                    let tag =
                        str_field(item, &["role", "kind", "task", "name", "filename", "file"])
                            .unwrap_or_default()
                            .to_ascii_lowercase();
                    if manifest.sr.is_none() && (tag.contains("sr") || tag.contains("span")) {
                        manifest.sr = Some(parse_entry(item));
                    } else if manifest.rife.is_none() && tag.contains("rife") {
                        manifest.rife = Some(parse_entry(item));
                    }
                }
            } else if let Some(obj) = models.as_object() {
                for (k, v) in obj {
                    let kl = k.to_ascii_lowercase();
                    if manifest.sr.is_none() && (kl.contains("sr") || kl.contains("span")) {
                        let mut entry = parse_entry(v);
                        if entry.file.is_none() && k.ends_with(".onnx") {
                            entry.file = Some(k.clone());
                        }
                        manifest.sr = Some(entry);
                    } else if manifest.rife.is_none() && kl.contains("rife") {
                        let mut entry = parse_entry(v);
                        if entry.file.is_none() && k.ends_with(".onnx") {
                            entry.file = Some(k.clone());
                        }
                        manifest.rife = Some(entry);
                    }
                }
            }
        }

        manifest
    }

    pub fn resolve_sr_path(&self) -> PathBuf {
        resolve_model_path(self.base_dir.as_deref(), self.sr.as_ref(), "sr_2x.onnx")
    }

    pub fn resolve_rife_path(&self) -> PathBuf {
        resolve_model_path(self.base_dir.as_deref(), self.rife.as_ref(), "rife_2x.onnx")
    }
}

fn collect_model_dirs(base_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !dirs.iter().any(|d| d == &p) {
            dirs.push(p);
        }
    };
    if let Some(base) = base_dir {
        push_unique(base.to_path_buf());
    }
    push_unique(models_dir());
    for cand in models_dir_candidates() {
        push_unique(cand);
    }
    dirs
}

fn resolve_model_path(
    base_dir: Option<&Path>,
    entry: Option<&ModelManifestEntry>,
    default_name: &str,
) -> PathBuf {
    let dirs = collect_model_dirs(base_dir);
    // Honor explicit manifest filenames before generic alias names so custom models aren't masked.
    if let Some(file) = entry.and_then(|e| e.file.as_deref()) {
        let candidate = Path::new(file);
        if candidate.is_absolute() && candidate.is_file() {
            return candidate.to_path_buf();
        }
        if !candidate.is_absolute() {
            for dir in &dirs {
                let in_dir = dir.join(candidate);
                if in_dir.is_file() {
                    return in_dir;
                }
            }
        }
    }
    for dir in &dirs {
        let default_path = dir.join(default_name);
        if default_path.is_file() {
            return default_path;
        }
    }
    let primary_dir = dirs.into_iter().next().unwrap_or_else(models_dir);
    if let Some(file) = entry.and_then(|e| e.file.as_deref()) {
        let p = Path::new(file);
        return if p.is_absolute() {
            p.to_path_buf()
        } else {
            primary_dir.join(p)
        };
    }
    primary_dir.join(default_name)
}

fn find_model_section<'a>(root: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    for k in keys {
        if let Some(v) = root.get(*k) {
            if v.is_object() {
                return Some(v);
            }
        }
    }
    if let Some(models) = root.get("models") {
        for k in keys {
            if let Some(v) = models.get(*k) {
                if v.is_object() {
                    return Some(v);
                }
            }
        }
    }
    None
}

fn str_field<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a str> {
    for k in keys {
        if let Some(s) = obj.get(*k).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return Some(s.trim());
            }
        }
    }
    None
}

fn parse_dtype(s: &str) -> Option<TensorDtype> {
    let l = s.trim().to_ascii_lowercase();
    if l.contains("16") || l == "half" || l == "f16" || l == "fp16" || l == "float16" {
        Some(TensorDtype::Fp16)
    } else if l.contains("32") || l == "float" || l == "f32" || l == "fp32" || l == "float32" {
        Some(TensorDtype::Fp32)
    } else {
        None
    }
}

fn parse_entry(val: &Value) -> ModelManifestEntry {
    let file = str_field(
        val,
        &[
            "alias_filename",
            "file",
            "filename",
            "original_filename",
            "path",
            "alias",
            "model",
            "onnx",
        ],
    )
    .map(str::to_string);

    let dtype = str_field(val, &["dtype", "precision", "data_type", "input_dtype"])
        .and_then(parse_dtype)
        .or_else(|| {
            val.get("inputs")
                .and_then(Value::as_array)
                .and_then(|arr| arr.first())
                .and_then(|inp| str_field(inp, &["dtype", "type", "data_type"]))
                .and_then(parse_dtype)
        });

    let channel_order = str_field(val, &["channel_order", "channels", "color_order", "format"])
        .map(ChannelOrder::from_str_lossy);

    let scale = val
        .get("scale")
        .or_else(|| val.get("scale_factor"))
        .and_then(Value::as_u64)
        .map(|v| v as u32);

    let align_multiple = val
        .get("alignment_multiple")
        .or_else(|| val.get("align_multiple"))
        .or_else(|| val.get("pad_multiple"))
        .or_else(|| val.get("alignment"))
        .or_else(|| val.get("divisor"))
        .and_then(Value::as_u64)
        .map(|v| v as u32);

    let rife_layout = str_field(
        val,
        &["input_mode", "input_layout", "layout", "input_order"],
    )
    .map(|s| {
        let l = s.to_ascii_lowercase();
        if l.contains("6") || l.contains("concat") || l.contains("single") {
            RifeInputLayout::Concat6Ch
        } else if l.contains("two") || l.contains("pair") || l.contains("3ch") {
            RifeInputLayout::Two3Ch
        } else {
            RifeInputLayout::Auto
        }
    })
    .unwrap_or(RifeInputLayout::Auto);

    let recommended_ep = str_field(val, &["recommended_ep"]).map(str::to_string);

    let value_range = val.get("value_range").and_then(|vr| {
        if let Some(arr) = vr.as_array() {
            if arr.len() >= 2 {
                return Some([
                    arr[0].as_f64().unwrap_or(0.0) as f32,
                    arr[1].as_f64().unwrap_or(1.0) as f32,
                ]);
            }
        }
        None
    });

    let input_names = extract_names(val.get("inputs"));
    let output_names = extract_names(val.get("outputs"));

    ModelManifestEntry {
        file,
        dtype,
        channel_order,
        scale,
        align_multiple,
        rife_layout,
        recommended_ep,
        value_range,
        input_names,
        output_names,
    }
}

fn extract_names(val: Option<&Value>) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(arr) = val.and_then(Value::as_array) {
        for item in arr {
            if let Some(s) = item.as_str() {
                out.push(s.to_string());
            } else if let Some(s) = str_field(item, &["name"]) {
                out.push(s.to_string());
            }
        }
    }
    out
}
