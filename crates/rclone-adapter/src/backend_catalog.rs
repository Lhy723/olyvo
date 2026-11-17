//! Read-only backend schema catalog from `rclone config providers`.
//!
//! The schema is metadata for building a form: backend names, descriptions,
//! option flags, type names, defaults and examples. Configured values are never
//! part of the model: rclone's `Value`/`ValueStr` fields are discarded, and
//! defaults/examples on `Sensitive` or `IsPassword` options are dropped too.
//! Nothing in this module writes a config file or starts a shell.

use crate::RcloneFailure;
use serde::Deserialize;
use serde::de::IgnoredAny;
use std::{collections::HashSet, fmt};

/// All backends reported by one `rclone config providers` call.
#[derive(Debug, Clone, PartialEq)]
pub struct BackendCatalog {
    backends: Vec<BackendSpec>,
}

impl BackendCatalog {
    /// Backends in the exact order reported by rclone. Callers that need a
    /// stable display order should sort by `name` themselves.
    pub fn backends(&self) -> &[BackendSpec] {
        &self.backends
    }

    /// Look up one backend by its rclone name.
    pub fn get(&self, name: &str) -> Option<&BackendSpec> {
        self.backends.iter().find(|backend| backend.name == name)
    }

    pub fn into_backends(self) -> Vec<BackendSpec> {
        self.backends
    }
}

/// Metadata for one rclone backend; no config values are stored.
#[derive(Debug, Clone, PartialEq)]
pub struct BackendSpec {
    pub name: String,
    pub description: String,
    pub prefix: String,
    pub aliases: Vec<String>,
    pub hidden: bool,
    pub overview: Option<BackendOverview>,
    pub options: Vec<BackendOption>,
}

/// Optional backend metadata used for grouping and search in a form.
#[derive(Debug, Clone, PartialEq)]
pub struct BackendOverview {
    pub backend: Option<String>,
    pub name: Option<String>,
    pub tier: Option<String>,
    pub maintainers: Option<String>,
    pub features_score: Option<i64>,
    pub integration_tests: Option<String>,
    pub data_integrity: Option<String>,
    pub performance: Option<String>,
    pub adoption: Option<String>,
    pub docs: Option<String>,
    pub security: Option<String>,
    pub virtual_backend: Option<bool>,
    pub remote: Option<String>,
    pub features: Vec<String>,
    pub hashes: Vec<String>,
    pub precision: Option<f64>,
}

/// One config question rclone advertises for a backend.
#[derive(Debug, Clone, PartialEq)]
pub struct BackendOption {
    pub key: String,
    /// rclone's `Provider` discriminator. The option identity is
    /// `(provider, key)`: real rclone repeats `password` for koofr's different
    /// provider variants, so a bare key is not unique.
    pub provider: Option<String>,
    pub kind: BackendOptionType,
    pub required: bool,
    pub is_password: bool,
    pub sensitive: bool,
    pub advanced: bool,
    pub hide: u32,
    /// Display default for non-secret fields only. `None` means either no
    /// default or a default that was deliberately withheld.
    pub default: Option<String>,
    pub examples: Vec<BackendOptionExample>,
    pub help: Option<String>,
}

impl BackendOption {
    /// A field whose value must be masked and never stored in UI state,
    /// confirmation text, logs or exports.
    pub fn is_secret(&self) -> bool {
        self.sensitive || self.is_password
    }
}

/// Option types advertised by rclone. Unknown future types are preserved as
/// [`Self::Other`] instead of rejecting an otherwise valid catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendOptionType {
    Bool,
    Int,
    Float64,
    String,
    StringArray,
    Bits,
    Duration,
    Encoding,
    Time,
    Tristate,
    SizeSuffix,
    CommaSepList,
    SpaceSepList,
    MtimeAtimeBtimeCtime,
    Other(String),
}

impl BackendOptionType {
    pub fn as_str(&self) -> &str {
        match self {
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Float64 => "float64",
            Self::String => "string",
            Self::StringArray => "stringArray",
            Self::Bits => "Bits",
            Self::Duration => "Duration",
            Self::Encoding => "Encoding",
            Self::Time => "Time",
            Self::Tristate => "Tristate",
            Self::SizeSuffix => "SizeSuffix",
            Self::CommaSepList => "CommaSepList",
            Self::SpaceSepList => "SpaceSepList",
            Self::MtimeAtimeBtimeCtime => "mtime|atime|btime|ctime",
            Self::Other(name) => name,
        }
    }
}

impl From<String> for BackendOptionType {
    fn from(name: String) -> Self {
        match name.as_str() {
            "bool" => Self::Bool,
            "int" => Self::Int,
            "float64" => Self::Float64,
            "string" => Self::String,
            "stringArray" => Self::StringArray,
            "Bits" => Self::Bits,
            "Duration" => Self::Duration,
            "Encoding" => Self::Encoding,
            "Time" => Self::Time,
            "Tristate" => Self::Tristate,
            "SizeSuffix" => Self::SizeSuffix,
            "CommaSepList" => Self::CommaSepList,
            "SpaceSepList" => Self::SpaceSepList,
            "mtime|atime|btime|ctime" => Self::MtimeAtimeBtimeCtime,
            _ => Self::Other(name),
        }
    }
}

impl fmt::Display for BackendOptionType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A non-secret example shown alongside an option in a form.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackendOptionExample {
    pub value: String,
    pub help: Option<String>,
}

const MAX_BACKEND_NAME_BYTES: usize = 256;
const MAX_BACKEND_DESCRIPTION_BYTES: usize = 8 * 1024;
const MAX_PREFIX_BYTES: usize = 256;
const MAX_ALIAS_BYTES: usize = 256;
const MAX_ALIASES: usize = 64;
const MAX_OPTIONS: usize = 512;
const MAX_OPTION_KEY_BYTES: usize = 256;
const MAX_PROVIDER_LIST_BYTES: usize = 4096;
const MAX_OPTION_HELP_BYTES: usize = 8 * 1024;
const MAX_OPTION_DEFAULT_BYTES: usize = 4 * 1024;
const MAX_EXAMPLES: usize = 512;
const MAX_EXAMPLE_VALUE_BYTES: usize = 2 * 1024;
const MAX_EXAMPLE_HELP_BYTES: usize = 2 * 1024;
const MAX_OVERVIEW_TEXT_BYTES: usize = 4 * 1024;
const MAX_OVERVIEW_LIST_ITEMS: usize = 64;
const MAX_OVERVIEW_LIST_ITEM_BYTES: usize = 256;

pub(crate) fn catalog_argv() -> [&'static str; 3] {
    ["--config=", "config", "providers"]
}

pub(crate) fn parse_backend_catalog(raw: &str) -> Result<BackendCatalog, RcloneFailure> {
    let rows: Vec<RawBackend> =
        serde_json::from_str(raw).map_err(|_| RcloneFailure::InvalidResponse)?;
    if rows.is_empty() {
        return Err(RcloneFailure::InvalidResponse);
    }
    let mut names = HashSet::with_capacity(rows.len());
    let mut backends = Vec::with_capacity(rows.len());
    for row in rows {
        if !is_safe_metadata(&row.name, MAX_BACKEND_NAME_BYTES)
            || !is_safe_metadata(&row.prefix, MAX_PREFIX_BYTES)
            || !row.aliases.as_ref().is_none_or(|aliases| {
                aliases.len() <= MAX_ALIASES
                    && aliases
                        .iter()
                        .all(|alias| is_safe_metadata(alias, MAX_ALIAS_BYTES))
            })
            || !is_safe_multiline(&row.description, MAX_BACKEND_DESCRIPTION_BYTES)
            || row.options.len() > MAX_OPTIONS
            || !row
                .options
                .iter()
                .all(|option| is_safe_metadata(&option.name, MAX_OPTION_KEY_BYTES))
            || !row.overview.as_ref().is_none_or(is_safe_overview)
            || !names.insert(row.name.clone())
        {
            return Err(RcloneFailure::InvalidResponse);
        }
        backends.push(BackendSpec {
            name: row.name,
            description: row.description,
            prefix: row.prefix,
            aliases: row.aliases.unwrap_or_default(),
            hidden: row.hidden,
            overview: row.overview.map(convert_overview),
            options: convert_options(row.options)?,
        });
    }
    Ok(BackendCatalog { backends })
}

fn convert_options(rows: Vec<RawBackendOption>) -> Result<Vec<BackendOption>, RcloneFailure> {
    let mut keys = HashSet::with_capacity(rows.len());
    let mut options = Vec::with_capacity(rows.len());
    for row in rows {
        let identity = (row.provider.clone(), row.name.clone());
        if !keys.insert(identity) {
            return Err(RcloneFailure::InvalidResponse);
        }
        if !row
            .provider
            .as_deref()
            .is_none_or(|provider| is_safe_metadata(provider, MAX_PROVIDER_LIST_BYTES))
        {
            return Err(RcloneFailure::InvalidResponse);
        }
        let secret = row.sensitive || row.is_password;
        let examples = if secret {
            Vec::new()
        } else {
            let examples = row.examples.unwrap_or_default();
            if examples.len() > MAX_EXAMPLES {
                return Err(RcloneFailure::InvalidResponse);
            }
            let mut converted = Vec::with_capacity(examples.len());
            for example in examples {
                let Some(value) = example.value else {
                    continue;
                };
                if !is_safe_multiline(&value, MAX_EXAMPLE_VALUE_BYTES)
                    || !example
                        .help
                        .as_deref()
                        .is_none_or(|help| is_safe_multiline(help, MAX_EXAMPLE_HELP_BYTES))
                    || value.len() > MAX_EXAMPLE_VALUE_BYTES
                {
                    return Err(RcloneFailure::InvalidResponse);
                }
                converted.push(BackendOptionExample {
                    value,
                    help: safe_optional_text(example.help, MAX_EXAMPLE_HELP_BYTES),
                });
            }
            converted
        };
        if !row
            .help
            .as_deref()
            .is_none_or(|help| is_safe_multiline(help, MAX_OPTION_HELP_BYTES))
            || !row
                .default_str
                .as_deref()
                .is_none_or(|default| is_safe_multiline(default, MAX_OPTION_DEFAULT_BYTES))
            || !is_safe_metadata(&row.type_name, MAX_OPTION_KEY_BYTES)
        {
            return Err(RcloneFailure::InvalidResponse);
        }
        options.push(BackendOption {
            key: row.name,
            provider: row.provider,
            kind: BackendOptionType::from(row.type_name),
            required: row.required,
            is_password: row.is_password,
            sensitive: row.sensitive,
            advanced: row.advanced,
            hide: row.hide,
            // Sensitive/password defaults and examples are values, not schema
            // metadata; keep only the flags that force masking.
            default: if secret {
                None
            } else {
                safe_optional_text(row.default_str, MAX_OPTION_DEFAULT_BYTES)
            },
            examples,
            help: safe_optional_text(row.help, MAX_OPTION_HELP_BYTES),
        });
    }
    Ok(options)
}

fn convert_overview(row: RawOverview) -> BackendOverview {
    BackendOverview {
        backend: safe_optional_text(row.backend, MAX_OVERVIEW_TEXT_BYTES),
        name: safe_optional_text(row.name, MAX_OVERVIEW_TEXT_BYTES),
        tier: safe_optional_text(row.tier, MAX_OVERVIEW_TEXT_BYTES),
        maintainers: safe_optional_text(row.maintainers, MAX_OVERVIEW_TEXT_BYTES),
        features_score: row.features_score,
        integration_tests: safe_optional_text(row.integration_tests, MAX_OVERVIEW_TEXT_BYTES),
        data_integrity: safe_optional_text(row.data_integrity, MAX_OVERVIEW_TEXT_BYTES),
        performance: safe_optional_text(row.performance, MAX_OVERVIEW_TEXT_BYTES),
        adoption: safe_optional_text(row.adoption, MAX_OVERVIEW_TEXT_BYTES),
        docs: safe_optional_text(row.docs, MAX_OVERVIEW_TEXT_BYTES),
        security: safe_optional_text(row.security, MAX_OVERVIEW_TEXT_BYTES),
        virtual_backend: row.virtual_backend,
        remote: safe_optional_text(row.remote, MAX_OVERVIEW_TEXT_BYTES),
        features: safe_text_list(row.features),
        hashes: safe_text_list(row.hashes),
        precision: row
            .precision
            .filter(|value| value.is_finite() && *value >= 0.0),
    }
}

fn has_safe_controls(value: &str) -> bool {
    value
        .chars()
        .all(|c| c == '\n' || c == '\r' || c == '\t' || !c.is_control())
}

fn is_safe_metadata(value: &str, max_bytes: usize) -> bool {
    !value.is_empty() && value.len() <= max_bytes && has_safe_controls(value)
}

fn is_safe_multiline(value: &str, max_bytes: usize) -> bool {
    value.len() <= max_bytes && has_safe_controls(value)
}

fn safe_optional_text(value: Option<String>, max_bytes: usize) -> Option<String> {
    value.filter(|value| is_safe_multiline(value, max_bytes))
}

fn safe_text_list(values: Option<Vec<String>>) -> Vec<String> {
    values
        .unwrap_or_default()
        .into_iter()
        .filter(|value| is_safe_metadata(value, MAX_OVERVIEW_LIST_ITEM_BYTES))
        .collect()
}

fn is_safe_overview(overview: &RawOverview) -> bool {
    [
        overview.backend.as_deref(),
        overview.name.as_deref(),
        overview.tier.as_deref(),
        overview.maintainers.as_deref(),
        overview.integration_tests.as_deref(),
        overview.data_integrity.as_deref(),
        overview.performance.as_deref(),
        overview.adoption.as_deref(),
        overview.docs.as_deref(),
        overview.security.as_deref(),
        overview.remote.as_deref(),
    ]
    .into_iter()
    .flatten()
    .all(|value| is_safe_multiline(value, MAX_OVERVIEW_TEXT_BYTES))
        && overview.features.as_ref().is_none_or(|values| {
            values.len() <= MAX_OVERVIEW_LIST_ITEMS
                && values
                    .iter()
                    .all(|value| is_safe_metadata(value, MAX_OVERVIEW_LIST_ITEM_BYTES))
        })
        && overview.hashes.as_ref().is_none_or(|values| {
            values.len() <= MAX_OVERVIEW_LIST_ITEMS
                && values
                    .iter()
                    .all(|value| is_safe_metadata(value, MAX_OVERVIEW_LIST_ITEM_BYTES))
        })
        && overview
            .precision
            .is_none_or(|value| value.is_finite() && value >= 0.0)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBackend {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Description")]
    description: String,
    #[serde(rename = "Prefix")]
    prefix: String,
    #[serde(rename = "Options")]
    options: Vec<RawBackendOption>,
    #[serde(rename = "Hide", default)]
    hidden: bool,
    #[serde(rename = "Aliases", default)]
    aliases: Option<Vec<String>>,
    #[serde(rename = "Overview", default)]
    overview: Option<RawOverview>,
    #[serde(rename = "CommandHelp", default)]
    _command_help: Option<IgnoredAny>,
    #[serde(rename = "MetadataInfo", default)]
    _metadata_info: Option<IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBackendOption {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "FieldName", default)]
    _field_name: Option<String>,
    #[serde(rename = "Help", default)]
    help: Option<String>,
    #[serde(rename = "Default", default)]
    _default: Option<IgnoredAny>,
    #[serde(rename = "Value", default)]
    _value: Option<IgnoredAny>,
    #[serde(rename = "Hide", default)]
    hide: u32,
    #[serde(rename = "Required")]
    required: bool,
    #[serde(rename = "IsPassword")]
    is_password: bool,
    #[serde(rename = "NoPrefix", default)]
    _no_prefix: bool,
    #[serde(rename = "Advanced")]
    advanced: bool,
    #[serde(rename = "Exclusive", default)]
    _exclusive: bool,
    #[serde(rename = "Sensitive")]
    sensitive: bool,
    #[serde(rename = "DefaultStr", default)]
    default_str: Option<String>,
    #[serde(rename = "ValueStr", default)]
    _value_str: Option<IgnoredAny>,
    #[serde(rename = "Examples", default)]
    examples: Option<Vec<RawOptionExample>>,
    #[serde(rename = "Type")]
    type_name: String,
    #[serde(rename = "Provider", default)]
    provider: Option<String>,
    #[serde(rename = "ShortOpt", default)]
    _short_opt: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOptionExample {
    #[serde(rename = "Value", default)]
    value: Option<String>,
    #[serde(rename = "Help", default)]
    help: Option<String>,
    #[serde(rename = "Provider", default)]
    _provider: Option<IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawOverview {
    #[serde(rename = "Backend", default)]
    backend: Option<String>,
    #[serde(rename = "Name", default)]
    name: Option<String>,
    #[serde(rename = "Tier", default)]
    tier: Option<String>,
    #[serde(rename = "Maintainers", default)]
    maintainers: Option<String>,
    #[serde(rename = "FeaturesScore", default)]
    features_score: Option<i64>,
    #[serde(rename = "IntegrationTests", default)]
    integration_tests: Option<String>,
    #[serde(rename = "DataIntegrity", default)]
    data_integrity: Option<String>,
    #[serde(rename = "Performance", default)]
    performance: Option<String>,
    #[serde(rename = "Adoption", default)]
    adoption: Option<String>,
    #[serde(rename = "Docs", default)]
    docs: Option<String>,
    #[serde(rename = "Security", default)]
    security: Option<String>,
    #[serde(rename = "Virtual", default)]
    virtual_backend: Option<bool>,
    #[serde(rename = "Remote", default)]
    remote: Option<String>,
    #[serde(rename = "Features", default)]
    features: Option<Vec<String>>,
    #[serde(rename = "Hashes", default)]
    hashes: Option<Vec<String>>,
    #[serde(rename = "Precision", default)]
    precision: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RcloneClient;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::{Duration, Instant};

    const SAMPLE: &str = r#"[
      {
        "Name": "sample",
        "Description": "A sample backend",
        "Prefix": "sample",
        "Options": [
          {
            "Name": "url",
            "FieldName": "",
            "Help": "Service URL.",
            "Default": "https://example.invalid",
            "Value": null,
            "Hide": 0,
            "Required": true,
            "IsPassword": false,
            "NoPrefix": false,
            "Advanced": false,
            "Exclusive": false,
            "Sensitive": false,
            "DefaultStr": "https://example.invalid",
            "ValueStr": "",
            "Examples": [{"Value": "https://example.invalid", "Help": "Example URL."}],
            "Type": "string"
          },
          {
            "Name": "pass",
            "FieldName": "",
            "Help": "Password.",
            "Default": "SENTINEL-PASSWORD-DEFAULT",
            "Value": "SENTINEL-PASSWORD-VALUE",
            "Hide": 0,
            "Required": false,
            "IsPassword": true,
            "NoPrefix": false,
            "Advanced": false,
            "Exclusive": false,
            "Sensitive": false,
            "DefaultStr": "SENTINEL-PASSWORD-DEFAULT-STR",
            "ValueStr": "SENTINEL-PASSWORD-VALUE-STR",
            "Examples": [{"Value": "SENTINEL-PASSWORD-EXAMPLE", "Help": "Never keep this."}],
            "Type": "string"
          },
          {
            "Name": "secret_access_key",
            "FieldName": "",
            "Help": "Secret key.",
            "Default": ["SENTINEL-SENSITIVE-DEFAULT"],
            "Value": null,
            "Hide": 2,
            "Required": false,
            "IsPassword": false,
            "NoPrefix": false,
            "Advanced": true,
            "Exclusive": false,
            "Sensitive": true,
            "DefaultStr": "SENTINEL-SENSITIVE-DEFAULT-STR",
            "ValueStr": "SENTINEL-SENSITIVE-VALUE-STR",
            "Examples": [{"Value": "SENTINEL-SENSITIVE-EXAMPLE", "Help": "Never keep this."}],
            "Type": "string"
          },
          {
            "Name": "chunk_size",
            "FieldName": "",
            "Help": "Chunk size.",
            "Default": 5242880,
            "Value": null,
            "Hide": 0,
            "Required": false,
            "IsPassword": false,
            "NoPrefix": false,
            "Advanced": true,
            "Exclusive": false,
            "Sensitive": false,
            "DefaultStr": "5Mi",
            "ValueStr": "5Mi",
            "Type": "SizeSuffix"
          }
        ],
        "CommandHelp": null,
        "Aliases": ["sample-old"],
        "Hide": false,
        "MetadataInfo": null,
        "Overview": {
          "Backend": "sample",
          "Name": "Sample",
          "Tier": "Tier 1",
          "Maintainers": "Core",
          "FeaturesScore": 7,
          "IntegrationTests": "Passing",
          "DataIntegrity": "Hash",
          "Performance": "High",
          "Adoption": "Widely used",
          "Docs": "Full",
          "Security": "High",
          "Virtual": false,
          "Remote": "sample:",
          "Features": ["Copy"],
          "Hashes": ["md5"],
          "Precision": 1
        }
      }
    ]"#;

    #[test]
    fn parses_metadata_and_drops_secret_values() {
        let catalog = parse_backend_catalog(SAMPLE).unwrap();
        let backend = catalog.get("sample").unwrap();
        assert_eq!(backend.description, "A sample backend");
        assert_eq!(backend.prefix, "sample");
        assert_eq!(backend.aliases, ["sample-old"]);
        assert_eq!(
            backend.overview.as_ref().unwrap().tier.as_deref(),
            Some("Tier 1")
        );

        let url = &backend.options[0];
        assert!(url.required);
        assert_eq!(url.key, "url");
        assert_eq!(url.kind, BackendOptionType::String);
        assert_eq!(url.default.as_deref(), Some("https://example.invalid"));
        assert_eq!(url.examples.len(), 1);

        let password = &backend.options[1];
        assert!(password.is_password);
        assert!(password.is_secret());
        assert_eq!(password.default, None);
        assert!(password.examples.is_empty());

        let sensitive = &backend.options[2];
        assert!(sensitive.sensitive);
        assert!(sensitive.is_secret());
        assert_eq!(sensitive.hide, 2);
        assert_eq!(sensitive.default, None);
        assert!(sensitive.examples.is_empty());

        let size = &backend.options[3];
        assert_eq!(size.kind, BackendOptionType::SizeSuffix);
        assert_eq!(size.default.as_deref(), Some("5Mi"));

        let debug = format!("{catalog:?}");
        for sentinel in ["SENTINEL-PASSWORD", "SENTINEL-SENSITIVE"] {
            assert!(!debug.contains(sentinel), "{sentinel} leaked through Debug");
        }
    }

    #[test]
    fn strict_parser_rejects_bad_catalogs() {
        for raw in [
            "",
            "{}",
            "[]",
            "[{}]",
            r#"[{"Name":"x","Description":"","Prefix":"x","Options":[],"Hide":false,"Unknown":1}]"#,
            r#"[{"Name":"x","Description":"","Prefix":"x","Options":[],"Hide":false},{"Name":"x","Description":"","Prefix":"x","Options":[],"Hide":false}]"#,
            r#"[{"Name":"x\u0007","Description":"","Prefix":"x","Options":[],"Hide":false}]"#,
            r#"[{"Name":"x","Description":"","Prefix":"x","Options":[{"Name":"o\u0007","Hide":0,"Required":false,"IsPassword":false,"Advanced":false,"Sensitive":false,"Type":"string"}],"Hide":false}]"#,
            r#"[{"Name":"x","Description":"","Prefix":"x","Options":[],"Hide":false,"Overview":{"Remote":"x\u0007"}}]"#,
            r#"[{"Name":"x","Description":"","Prefix":"x","Options":[{"Name":"dup","Hide":0,"Required":false,"IsPassword":false,"Advanced":false,"Sensitive":false,"Type":"string"},{"Name":"dup","Hide":0,"Required":false,"IsPassword":false,"Advanced":false,"Sensitive":false,"Type":"string"}],"Hide":false}]"#,
            r#"[{"Name":"x","Description":"","Prefix":"x","Options":[{"Name":"dup","Provider":"same","Hide":0,"Required":false,"IsPassword":false,"Advanced":false,"Sensitive":false,"Type":"string"},{"Name":"dup","Provider":"same","Hide":0,"Required":false,"IsPassword":false,"Advanced":false,"Sensitive":false,"Type":"string"}],"Hide":false}]"#,
        ] {
            assert!(
                matches!(
                    parse_backend_catalog(raw),
                    Err(RcloneFailure::InvalidResponse)
                ),
                "expected InvalidResponse for {raw}"
            );
        }
    }

    #[test]
    fn strict_parser_enforces_per_field_length_caps() {
        let too_long_name = "x".repeat(MAX_BACKEND_NAME_BYTES + 1);
        let too_long_description = "d".repeat(MAX_BACKEND_DESCRIPTION_BYTES + 1);
        let too_long_option_help = "h".repeat(MAX_OPTION_HELP_BYTES + 1);
        let too_long_default = "v".repeat(MAX_OPTION_DEFAULT_BYTES + 1);
        let too_long_example_value = "e".repeat(MAX_EXAMPLE_VALUE_BYTES + 1);
        let too_long_overview = "o".repeat(MAX_OVERVIEW_TEXT_BYTES + 1);
        for raw in [
            format!(
                r#"[{{"Name":"{too_long_name}","Description":"","Prefix":"x","Options":[],"Hide":false}}]"#
            ),
            format!(
                r#"[{{"Name":"x","Description":"{too_long_description}","Prefix":"x","Options":[],"Hide":false}}]"#
            ),
            format!(
                r#"[{{"Name":"x","Description":"","Prefix":"{too_long_name}","Options":[],"Hide":false}}]"#
            ),
            format!(
                r#"[{{"Name":"x","Description":"","Prefix":"x","Options":[{{"Name":"o","Hide":0,"Required":false,"IsPassword":false,"Advanced":false,"Sensitive":false,"Help":"{too_long_option_help}","Type":"string"}}],"Hide":false}}]"#
            ),
            format!(
                r#"[{{"Name":"x","Description":"","Prefix":"x","Options":[{{"Name":"o","Hide":0,"Required":false,"IsPassword":false,"Advanced":false,"Sensitive":false,"DefaultStr":"{too_long_default}","Type":"string"}}],"Hide":false}}]"#
            ),
            format!(
                r#"[{{"Name":"x","Description":"","Prefix":"x","Options":[{{"Name":"o","Hide":0,"Required":false,"IsPassword":false,"Advanced":false,"Sensitive":false,"Examples":[{{"Value":"{too_long_example_value}"}}],"Type":"string"}}],"Hide":false}}]"#
            ),
            format!(
                r#"[{{"Name":"x","Description":"","Prefix":"x","Options":[],"Hide":false,"Overview":{{"Remote":"{too_long_overview}"}}}}]"#
            ),
        ] {
            assert!(
                matches!(
                    parse_backend_catalog(&raw),
                    Err(RcloneFailure::InvalidResponse)
                ),
                "expected InvalidResponse for over-limit field: {raw}"
            );
        }
    }

    #[test]
    fn unknown_option_types_are_preserved() {
        let catalog = parse_backend_catalog(
            r#"[{"Name":"x","Description":"d","Prefix":"x","Options":[{"Name":"future","Hide":0,"Required":false,"IsPassword":false,"Advanced":false,"Sensitive":false,"Type":"FutureType"}],"Hide":false}]"#,
        )
        .unwrap();
        let option = &catalog.backends()[0].options[0];
        assert_eq!(
            option.kind,
            BackendOptionType::Other("FutureType".to_owned())
        );
        assert_eq!(option.kind.to_string(), "FutureType");
    }

    #[cfg(unix)]
    struct Shim {
        root: std::path::PathBuf,
        script: std::path::PathBuf,
        args: std::path::PathBuf,
    }

    #[cfg(unix)]
    impl Shim {
        fn new(name: &str, body: &str) -> Self {
            use std::os::unix::fs::PermissionsExt;

            let root = std::env::temp_dir().join(format!(
                "olyvo-backend-catalog-{}-{name}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(root.join("home")).unwrap();
            std::fs::create_dir_all(root.join("tmp")).unwrap();
            let script = root.join("rclone");
            let args = root.join("args.txt");
            let body = body
                .replace("{args}", args.to_str().unwrap())
                .replace("{home}", root.join("home").to_str().unwrap())
                .replace("{tmp}", root.join("tmp").to_str().unwrap());
            std::fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
            let mut permissions = std::fs::metadata(&script).unwrap().permissions();
            permissions.set_mode(0o755);
            std::fs::set_permissions(&script, permissions).unwrap();
            Self { root, script, args }
        }

        fn client(&self) -> RcloneClient {
            RcloneClient::with_executable(self.script.clone())
        }

        fn recorded_args(&self) -> Vec<String> {
            std::fs::read_to_string(&self.args)
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        }

        fn assert_no_config_files(&self) {
            for directory in ["home", "tmp"] {
                let remaining: Vec<_> = std::fs::read_dir(self.root.join(directory))
                    .unwrap()
                    .collect();
                assert!(
                    remaining.is_empty(),
                    "rclone wrote into {directory}: {remaining:?}"
                );
            }
            assert!(!self.root.join("rclone.conf").exists());
        }
    }

    #[cfg(unix)]
    impl Drop for Shim {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    #[cfg(unix)]
    fn output_shim(name: &str, output: &str, exit_code: i32) -> Shim {
        Shim::new(
            name,
            &format!(
                "HOME='{{home}}'\nexport HOME\nTMPDIR='{{tmp}}'\nexport TMPDIR\nprintf '%s\\n' \"$@\" > '{{args}}'\ncat <<'OLYVO_PROVIDERS'\n{output}\nOLYVO_PROVIDERS\nexit {exit_code}"
            ),
        )
    }

    #[cfg(unix)]
    #[test]
    fn backend_catalog_uses_exact_read_only_argv_and_parses_schema() {
        let shim = output_shim("full-schema", SAMPLE, 0);
        let catalog = shim
            .client()
            .backend_catalog(Duration::from_secs(2), &AtomicBool::new(false))
            .unwrap();
        assert_eq!(
            shim.recorded_args(),
            vec!["--config=", "config", "providers"]
        );
        for forbidden in [
            "rclone.conf",
            "--rc",
            "authorize",
            "sync",
            "delete",
            "purge",
            "move",
        ] {
            assert!(
                !shim
                    .recorded_args()
                    .iter()
                    .any(|arg| arg.contains(forbidden)),
                "forbidden argv token {forbidden}"
            );
        }
        assert_eq!(catalog.backends().len(), 1);
        assert!(catalog.get("sample").unwrap().options[1].is_secret());
        shim.assert_no_config_files();
    }

    #[cfg(unix)]
    #[test]
    fn backend_catalog_rejects_empty_and_invalid_output() {
        for (name, body) in [
            ("empty", "exit 0"),
            ("invalid-json", "printf '%s\\n' '{}'"),
            ("wrong-envelope", "printf '%s\\n' '[1]'"),
        ] {
            let shim = Shim::new(name, &format!("printf '%s\\n' \"$@\" > '{{args}}'\n{body}"));
            let result = shim
                .client()
                .backend_catalog(Duration::from_secs(2), &AtomicBool::new(false));
            assert!(
                matches!(result, Err(RcloneFailure::InvalidResponse)),
                "{name} must be InvalidResponse"
            );
            shim.assert_no_config_files();
        }
    }

    #[cfg(unix)]
    #[test]
    fn backend_catalog_reports_nonzero_exit_without_stderr() {
        let shim = Shim::new(
            "exit-secret",
            "printf '%s\\n' \"$@\" > '{args}'\necho 'SECRET-STDERR' >&2\nexit 3",
        );
        let error = shim
            .client()
            .backend_catalog(Duration::from_secs(2), &AtomicBool::new(false))
            .unwrap_err();
        assert!(matches!(error, RcloneFailure::CommandFailed(Some(3))));
        assert!(!error.to_string().contains("SECRET-STDERR"));
        shim.assert_no_config_files();
    }

    #[cfg(unix)]
    #[test]
    fn backend_catalog_times_out_and_reaps_the_child() {
        let shim = Shim::new(
            "timeout",
            "printf '%s\\n' \"$@\" > '{args}'\nexec sleep 0.3",
        );
        let result = shim
            .client()
            .backend_catalog(Duration::from_millis(50), &AtomicBool::new(false));
        assert!(matches!(result, Err(RcloneFailure::TimedOut { .. })));
        shim.assert_no_config_files();
    }

    #[cfg(unix)]
    #[test]
    fn backend_catalog_precancelled_does_not_spawn() {
        let shim = output_shim("precancelled", SAMPLE, 0);
        let result = shim
            .client()
            .backend_catalog(Duration::from_secs(2), &AtomicBool::new(true));
        assert!(matches!(result, Err(RcloneFailure::Cancelled)));
        assert!(!shim.args.exists());
        shim.assert_no_config_files();
    }

    #[cfg(unix)]
    #[test]
    fn backend_catalog_cancel_kills_a_running_child() {
        let shim = Shim::new(
            "running-cancel",
            "printf '%s\\n' \"$@\" > '{args}'\ndir=$(dirname '{args}')\ntouch \"$dir/started\"\nsleep 2\ntouch \"$dir/finished\"\nexit 0",
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let client = shim.client();
        let worker = {
            let cancel = Arc::clone(&cancel);
            std::thread::spawn(move || client.backend_catalog(Duration::from_secs(10), &cancel))
        };
        let started = shim.root.join("started");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !started.exists() {
            assert!(Instant::now() < deadline, "catalog shim never started");
            std::thread::sleep(Duration::from_millis(10));
        }
        cancel.store(true, Ordering::Relaxed);
        let result = worker.join().unwrap();
        assert!(matches!(result, Err(RcloneFailure::Cancelled)));
        assert!(!shim.root.join("finished").exists());
        shim.assert_no_config_files();
    }
}
