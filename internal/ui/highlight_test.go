package ui

import (
	"strings"
	"testing"

	"github.com/charmbracelet/lipgloss"
	"github.com/charmbracelet/x/ansi"
	"github.com/muesli/termenv"
)

// The cursor's background covers the whole row, past the styled parts in it.
func TestTheCursorHighlightsTheWholeRow(t *testing.T) {
	prev := lipgloss.ColorProfile()
	lipgloss.SetColorProfile(termenv.TrueColor)
	t.Cleanup(func() { lipgloss.SetColorProfile(prev) })

	probe := cursorStyle.Render("x")
	on := probe[:strings.Index(probe, "x")]
	if on == "" {
		t.Fatalf("the cursor style sets no background")
	}

	m := onLikedSongs(t, newTestModel(t))
	line := m.renderPage(80)[0] // the cursor row
	if !strings.HasPrefix(line, on) {
		t.Fatalf("the row must start with the background: %q", line)
	}
	body := strings.TrimSuffix(line, "\x1b[0m")
	for i := 0; ; {
		j := strings.Index(body[i:], "\x1b[0m")
		if j < 0 {
			break
		}
		i += j + len("\x1b[0m")
		if !strings.HasPrefix(body[i:], on) {
			t.Fatalf("a reset inside the row ends the background at %d: %q", i, line)
		}
	}
	if got := ansi.StringWidth(line); got != 80 {
		t.Fatalf("the background must span the width, row is %d wide", got)
	}
	if other := m.renderPage(80)[1]; strings.Contains(other, on) {
		t.Fatalf("only the cursor row is highlighted")
	}
}
