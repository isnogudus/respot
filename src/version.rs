//! Which build this is.

/// Names the build: the release it was tagged as (v0.1.0), else the commit
/// it was made from (+dirty for uncommitted changes), else the version of
/// the package, as for a build outside a git checkout.
pub fn version() -> String {
    version_of(
        env!("CARGO_PKG_VERSION"),
        env!("RESPOT_GIT_TAG"),
        env!("RESPOT_GIT_REV"),
        env!("RESPOT_GIT_DIRTY") == "true",
    )
}

fn version_of(package: &str, tag: &str, rev: &str, dirty: bool) -> String {
    if rev.is_empty() {
        return format!("v{package}");
    }
    if !tag.is_empty() && !dirty {
        return tag.to_string();
    }
    let mut v = format!("devel {}", &rev[..rev.len().min(12)]);
    if dirty {
        v += "+dirty";
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_names_the_build() {
        const REV: &str = "f79350c0af9a47f4b52ce1d29eb7a9e34a7405ee";
        for (name, tag, rev, dirty, want) in [
            ("release", "v0.1.0", REV, false, "v0.1.0"),
            ("commit", "", REV, false, "devel f79350c0af9a"),
            ("modified commit", "", REV, true, "devel f79350c0af9a+dirty"),
            (
                "modified release",
                "v0.1.0",
                REV,
                true,
                "devel f79350c0af9a+dirty",
            ),
            ("no checkout", "", "", false, "v0.1.0"),
        ] {
            assert_eq!(version_of("0.1.0", tag, rev, dirty), want, "{name}");
        }
    }
}
