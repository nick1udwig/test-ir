//! Placeholder core crate for the test-ir project scaffold.
//! Comparator and plugin logic are intentionally not implemented yet.

/// Returns the crate version. Useful as a tiny smoke-test surface.
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[cfg(test)]
mod tests {
    use super::version;

    #[test]
    fn version_is_non_empty() {
        assert!(!version().is_empty());
    }
}
