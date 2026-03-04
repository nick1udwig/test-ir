mod rust_test;
mod ts_vitest;

use std::fmt::{Display, Formatter};
use std::path::Path;
use std::str::FromStr;

use anyhow::{anyhow, Result};

use crate::ir::SuiteIr;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginId {
    TsVitest,
    RustTest,
}

impl PluginId {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TsVitest => "ts-vitest",
            Self::RustTest => "rust-test",
        }
    }
}

impl Display for PluginId {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for PluginId {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "ts-vitest" => Ok(Self::TsVitest),
            "rust-test" => Ok(Self::RustTest),
            _ => Err(anyhow!("unknown plugin id: {}", s)),
        }
    }
}

pub fn normalize_name(input: &str) -> String {
    let mut out = String::new();
    let mut prev_is_sep = true;
    let mut prev_is_lower_or_digit = false;

    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            let is_upper = ch.is_ascii_uppercase();
            if is_upper && prev_is_lower_or_digit && !prev_is_sep {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            prev_is_sep = false;
            prev_is_lower_or_digit = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        } else if !prev_is_sep {
            out.push('_');
            prev_is_sep = true;
            prev_is_lower_or_digit = false;
        }
    }

    while out.ends_with('_') {
        out.pop();
    }
    while out.starts_with('_') {
        out.remove(0);
    }

    out
}

pub fn compile_suite(plugin_id: PluginId, root: &Path) -> Result<SuiteIr> {
    match plugin_id {
        PluginId::TsVitest => ts_vitest::compile(root),
        PluginId::RustTest => rust_test::compile(root),
    }
}
