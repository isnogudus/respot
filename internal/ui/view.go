package ui

import (
	"errors"
	"fmt"
	"regexp"
	"strings"

	"github.com/charmbracelet/lipgloss"
	"github.com/charmbracelet/x/ansi"

	"github.com/isnogudus/respot/internal/api"
)

const (
	maxWidth = 100
	// footerHeight is the message line plus the key line.
	footerHeight = 2
)

var (
	green  = lipgloss.Color("#1DB954")
	subtle = lipgloss.AdaptiveColor{Light: "#9A9A9A", Dark: "#5C5C5C"}
	muted  = lipgloss.AdaptiveColor{Light: "#6B6B6B", Dark: "#A0A0A0"}
	red    = lipgloss.Color("#E5534B")

	titleStyle  = lipgloss.NewStyle().Bold(true)
	accentStyle = lipgloss.NewStyle().Foreground(green)
	boldAccent  = accentStyle.Bold(true)
	mutedStyle  = lipgloss.NewStyle().Foreground(muted)
	subtleStyle = lipgloss.NewStyle().Foreground(subtle)
	errStyle    = lipgloss.NewStyle().Foreground(red)
	cursorStyle = lipgloss.NewStyle().Background(lipgloss.AdaptiveColor{Light: "#E4F6EA", Dark: "#23352A"})
	keyStyle    = lipgloss.NewStyle().Foreground(green).Bold(true)
	boxStyle    = lipgloss.NewStyle().Border(lipgloss.RoundedBorder()).BorderForeground(green).Padding(0, 1)
)

func (m Model) contentWidth() int { return min(m.width, maxWidth) }

// headerHeight is the player, the rule and the breadcrumb: the device line
// and either the cover's rows or two compact lines.
func (m Model) headerHeight() int {
	if m.showCover() {
		return 1 + coverRows + 2
	}
	return 3 + 2
}

// listHeight is how many rows a page shows.
func (m Model) listHeight() int {
	return max(3, m.height-m.headerHeight()-footerHeight)
}

func (m Model) View() string {
	if m.width == 0 {
		return ""
	}
	w := m.contentWidth()

	lines := m.renderPlayer(w)
	lines = append(lines, subtleStyle.Render(strings.Repeat("─", w)), m.renderBreadcrumb(w))
	lines = append(lines, m.renderPage(w)...)

	bodyHeight := max(0, m.height-footerHeight)
	if len(lines) > bodyHeight {
		lines = lines[:bodyHeight]
	}
	for len(lines) < bodyHeight {
		lines = append(lines, "")
	}

	var box string
	switch {
	case m.showHelp:
		box = m.renderHelp(w)
	case m.menu != nil:
		box = m.renderMenu()
	}
	if box != "" {
		// Overlays stay below the player: drawing over the cover's cells
		// would cut through the image escape of its first row.
		x := max(0, (w-lipgloss.Width(box))/2)
		y := max(m.headerHeight(), (bodyHeight-lipgloss.Height(box))/2)
		lines = overlay(lines, box, x, y)
	}

	return strings.Join(lines, "\n") + "\n" + m.renderMessageLine() + "\n" + m.renderKeyLine()
}

// renderPlayer is the device line and the player, with the cover beside it
// when there is room, else two compact lines.
func (m Model) renderPlayer(w int) []string {
	left := boldAccent.Render(" ♫ respot")
	if st := m.status; st != nil {
		left += mutedStyle.Render(fmt.Sprintf("  %s · %s", st.DeviceName, strings.ToLower(st.DeviceType)))
	}
	var right string
	switch {
	case !m.reachable:
		right = errStyle.Render("● offline ")
	case m.wsUp:
		right = accentStyle.Render("● live ")
	default:
		right = subtleStyle.Render("● polling ")
	}
	device := left + strings.Repeat(" ", max(1, w-lipgloss.Width(left)-lipgloss.Width(right))) + right

	if !m.showCover() {
		return append([]string{device}, m.compactPlayer(w)...)
	}

	cover := m.coverCells()
	infoW := w - m.coverCols() - 3
	info := m.playerInfo(infoW)
	lines := []string{device}
	for i := range coverRows {
		line := " " + cover[i] + "  "
		if i < len(info) {
			line += ansi.Truncate(info[i], infoW, "…")
		}
		lines = append(lines, line)
	}
	return lines
}

func (m Model) trackOrNil() *api.Track {
	if m.status == nil {
		return nil
	}
	return m.status.Track
}

// stateLines explains why nothing plays, or nil when a track is there.
func (m Model) stateLines() []string {
	switch {
	case !m.loaded:
		return []string{mutedStyle.Render("Connecting to " + m.client.Base() + " …")}
	case !m.reachable:
		headline, hint := connProblem(m.connErr)
		return []string{errStyle.Render(headline + " at " + m.client.Base()), subtleStyle.Render(hint)}
	case m.status == nil:
		return m.loginLines()
	case m.status.Track == nil:
		return []string{mutedStyle.Render("Nothing playing."), subtleStyle.Render("Pick something below and press enter.")}
	}
	return nil
}

func (m Model) playIcon() string {
	st := m.status
	switch {
	case st.Buffering:
		return "…"
	case st.Stopped:
		return "■"
	case st.Paused:
		return "⏸"
	}
	return "▶"
}

// playMark is the mark in front of the playing track's row and of the row of
// the context that plays: the pause sign while playback is paused.
func (m Model) playMark() string {
	sign := "▶"
	if m.status != nil && m.status.Paused && !m.status.Buffering && !m.status.Stopped {
		sign = "⏸"
	}
	return accentStyle.Render(sign + " ")
}

func (m Model) titleWithHeart() string {
	t := m.status.Track
	title := accentStyle.Render(m.playIcon()) + " " + titleStyle.Render(t.Name)
	if liked, _ := m.likedState(t.URI); liked {
		title += accentStyle.Render(" ♥")
	}
	return title
}

func (m Model) progressLine(barW int) string {
	t := m.status.Track
	pos := m.position()
	frac := 0.0
	if t.Duration > 0 {
		frac = float64(pos) / float64(t.Duration)
	}
	return bar(frac, barW) + " " + mutedStyle.Render(fmt.Sprintf("%s / %s", fmtDur(pos), fmtDur(t.Duration)))
}

// playerInfo is the text beside the cover.
func (m Model) playerInfo(w int) []string {
	if lines := m.stateLines(); lines != nil {
		return append([]string{""}, lines...)
	}
	t := m.status.Track
	artists := mutedStyle.Render(strings.Join(t.ArtistNames, ", "))
	if album := albumLine(t); album != "" {
		artists += subtleStyle.Render(" · " + album)
	}
	from := ""
	if s := m.playingFrom(); s != "" {
		from = subtleStyle.Render(s)
	}
	return []string{m.titleWithHeart(), artists, from, m.progressLine(max(10, w-16)), m.controls()}
}

// compactPlayer is the player in two lines, without the cover.
func (m Model) compactPlayer(w int) []string {
	if lines := m.stateLines(); lines != nil {
		for i := range lines {
			lines[i] = " " + lines[i]
		}
		if len(lines) == 1 {
			lines = append(lines, "")
		}
		return lines[:2]
	}
	t := m.status.Track
	title := " " + m.titleWithHeart() + mutedStyle.Render(" — "+strings.Join(t.ArtistNames, ", "))
	if album := albumLine(t); album != "" {
		title += subtleStyle.Render(" · " + album)
	}
	progress := "   " + m.progressLine(24)
	controls := m.controls() + " "
	pad := w - lipgloss.Width(progress) - lipgloss.Width(controls)
	line2 := ansi.Truncate(progress, w, "…")
	if pad >= 2 {
		line2 = progress + strings.Repeat(" ", pad) + controls
	}
	return []string{ansi.Truncate(title, w, "…"), line2}
}

// controls is volume, shuffle, repeat and the audio format.
func (m Model) controls() string {
	st := m.status
	steps := max(1, st.VolumeSteps)
	parts := []string{mutedStyle.Render(fmt.Sprintf("vol %d%%", st.Volume*100/steps))}

	// Shuffle and repeat always show their state, next to the key that
	// changes it.
	shuffle := mutedStyle.Render("→ in order")
	if st.ShuffleContext {
		shuffle = accentStyle.Render("⤮ shuffle")
	}
	parts = append(parts, keyStyle.Render("s")+" "+shuffle)

	repeat := mutedStyle.Render("⟳ off")
	switch {
	case st.RepeatTrack:
		repeat = accentStyle.Render("⟳ track")
	case st.RepeatContext:
		repeat = accentStyle.Render("⟳ all")
	}
	parts = append(parts, keyStyle.Render("r")+" "+repeat)
	if st.Track != nil {
		if q := audioInfo(st.Track); q != "" {
			parts = append(parts, subtleStyle.Render(q))
		}
	}
	return strings.Join(parts, "   ")
}

var yearRe = regexp.MustCompile(`year:(\d{4})`)

func albumLine(t *api.Track) string {
	album := t.AlbumName
	if y := yearRe.FindStringSubmatch(t.ReleaseDate); y != nil {
		album += " (" + y[1] + ")"
	}
	return album
}

func audioInfo(t *api.Track) string {
	var parts []string
	if t.Codec != "" && t.Codec != "unknown" {
		parts = append(parts, t.Codec)
	}
	if t.Bitrate != nil {
		parts = append(parts, fmt.Sprintf("%d kbps", *t.Bitrate))
	}
	return strings.Join(parts, " ")
}

// renderBreadcrumb shows where the page sits, its size and filter.
func (m Model) renderBreadcrumb(w int) string {
	var crumbs []string
	for _, p := range m.stack {
		title := p.title
		if p.nowPlaying() {
			title = m.nowPlayingLabel()
		}
		crumbs = append(crumbs, title)
	}
	last := len(crumbs) - 1
	left := " " + subtleStyle.Render(strings.Join(crumbs[:last], " › "))
	if last > 0 {
		left += subtleStyle.Render(" › ")
	}
	left += titleStyle.Render(crumbs[last])

	p := m.page()
	info := ""
	if n := len(m.rowsOf(p)); n > 0 {
		info = fmt.Sprint(n)
		if p.filter != "" {
			info = fmt.Sprintf("%d of %d", len(m.rows()), n)
		} else if len(p.sets) > 0 {
			info = fmt.Sprintf("%d of %d", n, len(m.trackRowsAll()))
		}
	}
	if p.kind == pageSearch {
		info = ""
		if l := m.searchList(p); l != nil && p.search != searchTop && len(l.rows) > 0 {
			info = fmt.Sprintf("%d of %s", len(l.rows), searchCount(l))
		}
	}
	if p.filter != "" {
		info += accentStyle.Render("  /" + p.filter)
	}
	right := subtleStyle.Render(info) + " "
	pad := w - lipgloss.Width(left) - lipgloss.Width(right)
	if pad < 2 {
		return ansi.Truncate(left, w, "…")
	}
	return left + strings.Repeat(" ", pad) + right
}

// renderPage is the visible rows of the page, or why there are none.
func (m Model) renderPage(w int) []string {
	p := *m.page()
	rows := m.rows()
	if len(rows) == 0 {
		return []string{subtleStyle.Render(" " + m.emptyText())}
	}

	height := m.listHeight()
	scrollTo(p.cursor, &p.offset, height)
	playingCtx, playingTrack := m.contextURI(), m.currentURI()
	numW := len(fmt.Sprint(len(m.rowsOf(m.page()))))
	orderAt := -1
	if m.showsOrder() {
		orderAt = m.orderPosition()
	}

	var out []string
	for i := p.offset; i < len(rows) && i < p.offset+height; i++ {
		r := rows[i]
		mark := "  "
		// The playing track is marked wherever it is listed, also in a list
		// it does not play from. The play order can hold it twice: there
		// only the entry that plays is marked.
		playing := (r.kind == rowTrack && r.uri == playingTrack && (orderAt < 0 || orderAt == r.index)) ||
			(r.kind == rowLink && r.uri != "" && r.uri == playingCtx)
		if playing {
			mark = m.playMark()
		}

		var lead, info string
		switch r.kind {
		case rowTrack:
			lead = subtleStyle.Render(fmt.Sprintf("%*d ", numW, r.index+1))
			heart := "  "
			if liked, _ := m.likedState(r.uri); liked {
				heart = accentStyle.Render("♥ ")
			}
			dur := ""
			if r.track != nil && r.track.Track != nil {
				dur = fmtDur(r.track.Track.Duration)
			}
			info = heart + mutedStyle.Render(dur)
		default:
			lead = accentStyle.Render(r.icon) + " "
			info = mutedStyle.Render(r.info) + subtleStyle.Render(" ›")
		}

		label := r.label
		if playing {
			label = accentStyle.Render(label)
		}
		prefix := " " + mark + lead
		avail := w - lipgloss.Width(prefix) - lipgloss.Width(info) - 2
		label = ansi.Truncate(label, max(5, avail), "…")
		pad := max(1, w-1-lipgloss.Width(prefix)-lipgloss.Width(label)-lipgloss.Width(info))
		line := prefix + label + strings.Repeat(" ", pad) + info + " "
		if i == p.cursor {
			line = highlight(line, w)
		}
		out = append(out, line)
	}
	return out
}

// emptyText explains an empty page.
func (m Model) emptyText() string {
	p := m.page()
	if p.filter != "" {
		return "Nothing matches /" + p.filter + " — esc clears the filter."
	}
	lib := m.library
	state := func(s loadState, what string) string {
		switch {
		case s.err != nil:
			return libraryErrText(s.err)
		case !s.loaded:
			return "Loading " + what + " …"
		}
		return "No " + what + " in your library."
	}
	switch p.kind {
	case pagePlaylists:
		return state(lib.playlistsState, "playlists")
	case pageAlbums:
		return state(lib.albumsState, "albums")
	case pageArtists:
		return state(lib.artistsState, "artists")
	case pageSearch:
		return m.searchEmptyText(p)
	case pageTracks:
		uri := m.listURI()
		ls := m.lists[uri]
		switch {
		case uri == "":
			return "Nothing is playing from a playlist, album or Liked Songs."
		case ls == nil || (ls.err == nil && (ls.ct == nil || !ls.ct.Ready)):
			return "Loading tracks …"
		case errors.Is(ls.err, api.ErrContextTracksUnavailable):
			return "Track listing needs `metadata: { enabled: true }` in the daemon's config.yml."
		case ls.err != nil:
			return ls.err.Error()
		}
		if op, waiting := m.pendingSet(p); waiting {
			if ls := m.lists[op.uri]; ls != nil && ls.err != nil {
				return op.name + ": " + ls.err.Error()
			}
			return "Loading " + op.name + " to compare with …"
		}
		if len(p.sets) > 0 && len(m.trackRowsAll()) > 0 {
			return "No tracks are left — ← goes back."
		}
		return "No tracks."
	}
	return ""
}

// renderMessageLine shows the input prompt, the last error or a note; it is
// blank otherwise.
func (m Model) renderMessageLine() string {
	w := m.contentWidth()
	switch {
	case m.mode != inputNone:
		return " " + m.input.View() + subtleStyle.Render("   enter ok · esc cancel")
	case m.err != nil:
		return ansi.Truncate(errStyle.Render(" ✗ "+m.err.Error()), w, "…")
	case m.note != "":
		return ansi.Truncate(accentStyle.Render(" ✓ "+m.note), w, "…")
	}
	return ""
}

// renderKeyLine is the always-visible line of the essential keys.
func (m Model) renderKeyLine() string {
	keys := [][2]string{{"↑↓", "move"}, {"→", "open"}, {"←", "back"}, {"⏎", "play"}, {"space", "pause"},
		{"⇧←→", "seek"}, {"/", "filter"}, {"?", "help"}, {"q", "quit"}}
	var parts []string
	for _, k := range keys {
		parts = append(parts, keyStyle.Render(k[0])+" "+subtleStyle.Render(k[1]))
	}
	return ansi.Truncate(" "+strings.Join(parts, "  "), m.contentWidth(), "…")
}

func (m Model) renderHelp(w int) string {
	sections := []struct {
		title string
		rows  [][2]string
	}{
		{"Browse", [][2]string{
			{"↑ ↓  j k", "move (pgup pgdn g G)"},
			{"→  l", "open · on a track: actions"},
			{"←  h", "back"},
			{"enter", "play the row"},
			{"/", "filter this page (esc clears)"},
			{"m", "start page"},
			{"c", "now playing, on the playing track"},
			{"ctrl+r", "reload the library"},
			{"i", "show / hide the cover"},
		}},
		{"Player", [][2]string{
			{"space", "play / pause"},
			{"n  p", "next / previous track"},
			{"⇧← ⇧→", "seek ±10 s"},
			{"+  -", "volume ±5 %"},
			{"s", "shuffle ⤮ / play in order →"},
			{"r", "repeat off → all → track"},
		}},
		{"Tracks", [][2]string{
			{"f", "add to / remove from Liked Songs"},
			{"A", "add to Liked Songs or a playlist"},
			{"e", "add selected track to the queue"},
			{"x", "remove selected track from your playlist, or delete the selected playlist"},
			{"N", "new playlist, at the top of your library"},
			{"F", "filter the track list by a playlist: without its tracks, or only those also in it"},
			{"S", "search Spotify for tracks, artists, albums and playlists"},
			{"o  a", "play / queue a Spotify URI or link"},
		}},
	}
	var b strings.Builder
	for i, s := range sections {
		if i > 0 {
			b.WriteString("\n")
		}
		b.WriteString(titleStyle.Render(s.title) + "\n")
		for _, r := range s.rows {
			b.WriteString(keyStyle.Render(fmt.Sprintf("%-10s", r[0])) + mutedStyle.Render(r[1]) + "\n")
		}
	}
	b.WriteString("\n" + subtleStyle.Render("any key closes"))
	return boxStyle.Width(min(56, w-4)).Render(b.String())
}

func bar(frac float64, width int) string {
	frac = max(0, min(frac, 1))
	filled := int(frac*float64(width) + 0.5)
	return accentStyle.Render(strings.Repeat("━", filled)) + subtleStyle.Render(strings.Repeat("─", width-filled))
}

func fmtDur(ms int64) string {
	s := ms / 1000
	if s >= 3600 {
		return fmt.Sprintf("%d:%02d:%02d", s/3600, s/60%60, s%60)
	}
	return fmt.Sprintf("%d:%02d", s/60, s%60)
}

// highlight gives a rendered line the cursor's background across the width
// w. The styled parts inside it each end with a reset, which would end the
// background with them, so it is set again after every one.
func highlight(line string, w int) string {
	probe := cursorStyle.Render("x")
	on := probe[:strings.Index(probe, "x")]
	if on == "" {
		return cursorStyle.Width(w).Render(line) // no colors to set
	}
	line += strings.Repeat(" ", max(0, w-lipgloss.Width(line)))
	for _, reset := range []string{"\x1b[0m", "\x1b[m"} {
		line = strings.ReplaceAll(line, reset, reset+on)
	}
	return on + line + "\x1b[0m"
}
