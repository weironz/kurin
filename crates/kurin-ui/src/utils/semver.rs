/// Validate a semantic version string, allowing optional leading `v` and surrounding whitespace.
pub fn is_valid_semver(version: &str) -> bool {
    let trimmed = version.trim();
    let text = trimmed.strip_prefix('v').unwrap_or(trimmed);
    !text.is_empty() && semver::Version::parse(text).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_validation() {
        assert!(is_valid_semver("1.34.0"));
        assert!(is_valid_semver("v1.34.0"));
        assert!(is_valid_semver(" 1.34.0-rc.1+build.42 "));
        assert!(!is_valid_semver(""));
        assert!(!is_valid_semver("1.34"));
        assert!(!is_valid_semver("vv1.34.0"));
        assert!(!is_valid_semver("not-a-version"));
        assert!(!is_valid_semver("01.2.3"));
    }
}
