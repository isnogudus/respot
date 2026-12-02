package main

import "runtime/debug"

// version names the build: the module version go install stamps for a
// release (v0.1.0), else what the go command derived from the checkout
// (a pseudo-version, +dirty for uncommitted changes), else the commit.
func version() string {
	info, ok := debug.ReadBuildInfo()
	if !ok {
		return "unknown"
	}
	return versionOf(info)
}

func versionOf(info *debug.BuildInfo) string {
	if v := info.Main.Version; v != "" && v != "(devel)" {
		return v
	}
	var rev, modified string
	for _, s := range info.Settings {
		switch s.Key {
		case "vcs.revision":
			rev = s.Value
		case "vcs.modified":
			modified = s.Value
		}
	}
	if rev == "" {
		return "devel"
	}
	v := "devel " + rev[:min(12, len(rev))]
	if modified == "true" {
		v += "+dirty"
	}
	return v
}
