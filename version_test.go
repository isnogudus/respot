package main

import (
	"runtime/debug"
	"testing"
)

func TestVersionNamesTheBuild(t *testing.T) {
	for _, tc := range []struct {
		name string
		info debug.BuildInfo
		want string
	}{
		{"release", debug.BuildInfo{Main: debug.Module{Version: "v0.1.0"}}, "v0.1.0"},
		{"pseudo-version", debug.BuildInfo{Main: debug.Module{Version: "v0.1.1-0.20261202120000-f79350c0af9a+dirty"}}, "v0.1.1-0.20261202120000-f79350c0af9a+dirty"},
		{"commit", debug.BuildInfo{
			Main:     debug.Module{Version: "(devel)"},
			Settings: []debug.BuildSetting{{Key: "vcs.revision", Value: "f79350c0af9a47f4b52ce1d29eb7a9e34a7405ee"}},
		}, "devel f79350c0af9a"},
		{"modified commit", debug.BuildInfo{
			Main: debug.Module{Version: "(devel)"},
			Settings: []debug.BuildSetting{
				{Key: "vcs.revision", Value: "f79350c0af9a47f4b52ce1d29eb7a9e34a7405ee"},
				{Key: "vcs.modified", Value: "true"},
			},
		}, "devel f79350c0af9a+dirty"},
		{"nothing known", debug.BuildInfo{Main: debug.Module{Version: "(devel)"}}, "devel"},
	} {
		if got := versionOf(&tc.info); got != tc.want {
			t.Errorf("%s: version = %q, want %q", tc.name, got, tc.want)
		}
	}
}
