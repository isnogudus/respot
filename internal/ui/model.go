// Package ui implements the Bubble Tea terminal UI.
//
// The UI is a stack of pages browsed like lynx: ↑/↓ move, → opens the row
// under the cursor, ← goes back, Enter plays. The player sits on top.
package ui

import (
	"context"
	"errors"
	"net/url"
	"slices"
	"strings"
	"time"

	"github.com/charmbracelet/bubbles/textinput"
	tea "github.com/charmbracelet/bubbletea"

	"github.com/isnogudus/respot/internal/api"
)

const (
	pollInterval     = 2 * time.Second
	tickInterval     = 250 * time.Millisecond
	listPollInterval = time.Second
	// listMaxStalls is how many polls in a row may bring no newly resolved
	// tracks before a list stops polling; a daemon whose cache cannot hold
	// the whole list would otherwise be asked forever.
	listMaxStalls  = 15
	seekStepMs     = 10_000
	errorTTL       = 6 * time.Second
	requestTimeout = 5 * time.Second
)

type (
	// EventMsg carries a daemon event from the WebSocket.
	EventMsg api.Event
	// WSStateMsg reports whether the event WebSocket is connected.
	WSStateMsg bool

	statusMsg struct {
		st  *api.Status
		err error
	}
	actionMsg   struct{ err error }
	tickMsg     time.Time
	pollMsg     time.Time
	listPollMsg struct{ uri string }
	listMsg     struct {
		uri string
		ct  *api.ContextTracks
		err error
	}
)

type inputMode int

const (
	inputNone inputMode = iota
	inputPlay
	inputQueue
	inputFilter
	inputNewPlaylist
	inputSearch
)

// listState is a loaded context track listing.
type listState struct {
	ct     *api.ContextTracks
	err    error
	stalls int // polls in a row without newly resolved tracks
	// stale is set when a write changed the context: the listing is shown
	// until a new one is ready, and loaded again before it is shown next.
	stale bool
	// at is when the daemon last answered with the listing ready.
	at time.Time
}

// listTTL is how long a loaded listing is shown without asking the daemon
// again, as long as the daemon reuses one: a playlist changed elsewhere, or
// renewed like Discover Weekly, shows once a page opens it after that.
const listTTL = 5 * time.Minute

// Model is the root UI model.
type Model struct {
	client *api.Client

	status    *api.Status
	statusAt  time.Time
	trackHeld bool // status shows the last track while the next one loads
	// keyRefusals counts audio keys Spotify refused in a row, see notePlaybackError.
	keyRefusals int
	loaded      bool
	reachable   bool
	connErr     error
	wsUp        bool

	err    error
	errAt  time.Time
	note   string
	noteAt time.Time

	width, height int
	showHelp      bool

	// stack holds the pages browsed into; stack[0] is the start page.
	stack []page

	// lists caches context track listings by URI, so going back to a page
	// does not load it again.
	lists map[string]*listState

	followURI string // playing track the cursor was last moved to automatically
	navigated bool   // user moved the cursor on the followed list

	library libraryData

	menu *menu

	covers     covers
	coverMode  CoverMode
	coverOff   bool    // hidden with i
	cellAspect float64 // cell height over width, 0 when unknown

	// Liked state of tracks, asked for the playing track and visible rows.
	liked            map[string]bool
	likedPending     map[string]bool
	likedAt          time.Time
	likedUnavailable bool

	mode  inputMode
	input textinput.Model

	// queue is the play order as the daemon last listed it.
	queue            *api.Queue
	queueUnavailable bool
	// queueOrigins names where respot queued tracks from, by uri.
	queueOrigins map[string]string

	// searches are the results of the searches made, by query.
	searches map[string]*searchState

	// played is a filtered page playing as a list, or nil.
	played *playedList

	// selectPlaylist is a playlist just created, for the cursor to land on
	// once the playlists reload.
	selectPlaylist string

	// Login state of a daemon without a Spotify session.
	loginKnown bool
	loginReady bool
	loginAuth  *api.DeviceAuth
}

// Options configure the UI.
type Options struct {
	Cover CoverMode
}

// New creates the root model.
func New(client *api.Client, opts Options) Model {
	ti := textinput.New()
	ti.CharLimit = 256
	return Model{
		client:    client,
		input:     ti,
		stack:     []page{{kind: pageHome, title: "Start"}},
		lists:     map[string]*listState{},
		coverMode: opts.Cover.resolve(),
	}
}

func (m Model) Init() tea.Cmd {
	return tea.Batch(m.fetchStatus(), tick(), poll(), m.fetchPlaylists(), m.fetchAlbums(), m.fetchArtists())
}

func tick() tea.Cmd {
	return tea.Tick(tickInterval, func(t time.Time) tea.Msg { return tickMsg(t) })
}

func poll() tea.Cmd {
	return tea.Tick(pollInterval, func(t time.Time) tea.Msg { return pollMsg(t) })
}

func (m Model) fetchStatus() tea.Cmd {
	return func() tea.Msg {
		ctx, cancel := context.WithTimeout(context.Background(), requestTimeout)
		defer cancel()
		st, err := m.client.Status(ctx)
		return statusMsg{st: st, err: err}
	}
}

// action runs a player command and reports its result.
func (m Model) action(fn func(context.Context) error) tea.Cmd {
	return func() tea.Msg {
		ctx, cancel := context.WithTimeout(context.Background(), requestTimeout)
		defer cancel()
		return actionMsg{err: fn(ctx)}
	}
}

func (m *Model) setErr(err error) {
	m.err, m.errAt = err, time.Now()
}

func (m *Model) setNote(note string) {
	m.note, m.noteAt = note, time.Now()
}

// position returns the interpolated playback position in milliseconds.
func (m Model) position() int64 {
	st := m.status
	if st == nil || st.Track == nil {
		return 0
	}
	pos := st.Track.Position
	if !st.Paused && !st.Stopped && (!st.Buffering || m.trackHeld) {
		pos += time.Since(m.statusAt).Milliseconds()
	}
	return max(0, min(pos, st.Track.Duration))
}

// contextURI is the playing context, or for a filtered list respot plays
// the listing it filters.
func (m Model) contextURI() string {
	if p := m.playingList(); p != nil {
		return p.uri
	}
	return m.statusContextURI()
}

// statusContextURI is the context the daemon reports playing.
func (m Model) statusContextURI() string {
	if m.status == nil || m.status.ContextURI == nil {
		return ""
	}
	return *m.status.ContextURI
}

func (m Model) currentURI() string {
	if m.status == nil || m.status.Track == nil {
		return ""
	}
	return m.status.Track.URI
}

func (m Model) username() string {
	if m.status == nil {
		return ""
	}
	return m.status.Username
}

func (m Model) Update(msg tea.Msg) (tea.Model, tea.Cmd) {
	switch msg := msg.(type) {
	case tea.WindowSizeMsg:
		m.width, m.height = msg.Width, msg.Height
		m.input.Width = max(10, min(msg.Width, maxWidth)-40)
		m.cellAspect = terminalCellAspect()
		m.clampOffset()
		return m, nil

	case tickMsg:
		if m.errExpired() {
			m.err = nil
		}
		if m.note != "" && time.Since(m.noteAt) > errorTTL {
			m.note = ""
		}
		return m, tick()

	case pollMsg:
		return m, tea.Batch(m.fetchStatus(), poll())

	case EventMsg:
		switch msg.Type {
		case "queue":
			return m, tea.Batch(m.fetchStatus(), m.fetchQueue())
		case "playback_error":
			m.notePlaybackError(msg.Data)
		case "metadata":
			m.noteTrackLoaded()
		}
		return m, m.fetchStatus()

	case queueMsg:
		return m.applyQueue(msg)

	case playListMsg:
		return m.applyPlayList(msg)

	case searchMsg:
		return m.applySearch(msg)

	case listUpdatedMsg:
		return m.applyListUpdated(msg)

	case actionMsg:
		if msg.err != nil {
			m.setErr(msg.err)
		}
		return m, m.fetchStatus()

	case WSStateMsg:
		m.wsUp = bool(msg)
		return m, nil

	case statusMsg:
		m.loaded = true
		if msg.err != nil {
			m.reachable, m.connErr = false, msg.err
			return m, nil
		}
		hadSession := m.status != nil
		m.reachable, m.connErr = true, nil
		st, held := m.holdTrack(msg.st)
		m.status, m.statusAt, m.trackHeld = st, time.Now(), held
		m.syncPlayed()
		if msg.st == nil {
			return m, m.fetchLogin()
		}
		m.loginKnown, m.loginAuth = false, nil
		var retry tea.Cmd
		if !hadSession {
			retry = m.retryFailedLibrary()
		}
		cmd := m.syncList()
		m.followCursor(false)
		return m, tea.Batch(cmd, m.fetchLiked(), m.fetchCovers(), retry, m.syncQueue())

	case loginMsg:
		if msg.err == nil && m.status == nil {
			m.loginKnown, m.loginReady, m.loginAuth = true, msg.ready, msg.auth
		}
		return m, nil

	case coverMsg:
		return m.applyCover(msg), nil

	case listMsg:
		return m.applyList(msg)

	case listPollMsg:
		if slices.Contains(m.watchedLists(), msg.uri) {
			return m, m.fetchList(msg.uri)
		}
		return m, nil

	case playlistsMsg, albumsMsg, artistsMsg:
		m.library.apply(msg)
		if _, ok := msg.(playlistsMsg); ok && m.selectPlaylist != "" {
			m.cursorToPlaylist(m.selectPlaylist)
			m.selectPlaylist = ""
		}
		m.clampCursor()
		return m, nil

	case likedMsg:
		return m.applyLiked(msg)

	case duplicateMsg:
		return m.askAddAgain(msg), nil

	case libraryWriteMsg:
		if msg.err != nil {
			m.setErr(msg.err)
		} else {
			m.setNote(msg.note)
			if msg.likedURI != "" && m.liked != nil {
				m.liked[msg.likedURI] = msg.liked
			}
		}
		var cmds []tea.Cmd
		if msg.changed != "" {
			cmds = append(cmds, m.listChanged(msg.changed))
		}
		if msg.playlistsChanged {
			cmds = append(cmds, m.fetchPlaylists())
		}
		if msg.created != "" {
			m.selectPlaylist = msg.created
		}
		return m, tea.Batch(cmds...)

	case tea.KeyMsg:
		switch {
		case m.mode != inputNone:
			return m.updateInput(msg)
		case m.showHelp:
			m.showHelp = false
			return m, nil
		case m.menu != nil:
			return m.handleMenuKey(msg)
		}
		return m.handleKey(msg)
	}
	return m, nil
}

// handleKey handles keys on the pages; menus and inputs have their own.
func (m Model) handleKey(msg tea.KeyMsg) (tea.Model, tea.Cmd) {
	st := m.status
	switch msg.String() {
	case "ctrl+c", "q":
		return m, tea.Quit
	case "?":
		m.showHelp = true
		return m, nil
	case " ":
		return m, m.action(m.client.PlayPause)
	case "n":
		return m, m.action(m.client.Next)
	case "p":
		return m, m.action(m.client.Prev)
	case "shift+right":
		return m, m.action(func(ctx context.Context) error { return m.client.Seek(ctx, seekStepMs, true) })
	case "shift+left":
		return m, m.action(func(ctx context.Context) error { return m.client.Seek(ctx, -seekStepMs, true) })
	case "+", "=":
		return m, m.volumeCmd(1)
	case "-", "_":
		return m, m.volumeCmd(-1)
	case "s":
		if st == nil {
			return m, nil
		}
		on := !st.ShuffleContext
		// Show the new mode at once; the status that follows confirms it.
		next := *st
		next.ShuffleContext = on
		m.status = &next
		m.setNote(map[bool]string{true: "Shuffle on", false: "Playing in order"}[on])
		return m, m.action(func(ctx context.Context) error { return m.client.SetShuffle(ctx, on) })
	case "r":
		if st == nil {
			return m, nil
		}
		next := *st
		switch {
		case st.RepeatTrack:
			next.RepeatTrack, next.RepeatContext = false, false
			m.setNote("Repeat off")
		case st.RepeatContext:
			next.RepeatTrack = true
			m.setNote("Repeat track")
		default:
			next.RepeatContext = true
			m.setNote("Repeat all")
		}
		m.status = &next
		return m, m.action(m.cycleRepeat(st))
	case "f":
		return m.toggleLiked()
	case "A":
		return m.openAddMenu()
	case "e":
		return m.enqueueSelected()
	case "x":
		return m.removeSelected()
	case "N":
		return m.startInput(inputNewPlaylist)
	case "F":
		return m.openSetMenu()
	case "S":
		return m.startInput(inputSearch)
	case "o":
		return m.startInput(inputPlay)
	case "a":
		return m.startInput(inputQueue)
	case "/":
		return m.startInput(inputFilter)
	case "i":
		m.coverOff = !m.coverOff
		m.clampOffset()
		return m, m.fetchCovers()
	case "m":
		return m.goHome()
	case "c":
		return m.goNowPlaying()
	case "ctrl+r":
		return m, m.reloadLibrary()
	case "esc":
		if p := m.page(); p.filter != "" {
			p.filter, p.cursor, p.offset = "", 0, 0
		}
		return m, nil
	}
	return m.handlePageKey(msg)
}

func (m Model) volumeCmd(dir int) tea.Cmd {
	steps := 100
	if m.status != nil && m.status.VolumeSteps > 0 {
		steps = m.status.VolumeSteps
	}
	delta := dir * max(1, steps/20)
	return m.action(func(ctx context.Context) error { return m.client.SetVolume(ctx, delta, true) })
}

// cycleRepeat advances off → context → track → off.
func (m Model) cycleRepeat(st *api.Status) func(context.Context) error {
	c := m.client
	return func(ctx context.Context) error {
		switch {
		case st.RepeatTrack:
			if err := c.SetRepeatTrack(ctx, false); err != nil {
				return err
			}
			return c.SetRepeatContext(ctx, false)
		case st.RepeatContext:
			return c.SetRepeatTrack(ctx, true)
		default:
			return c.SetRepeatContext(ctx, true)
		}
	}
}

func (m Model) startInput(mode inputMode) (tea.Model, tea.Cmd) {
	m.mode = mode
	m.input.SetValue("")
	m.input.Placeholder = "spotify:… or https://open.spotify.com/…"
	switch mode {
	case inputPlay:
		m.input.Prompt = "Play URI: "
	case inputQueue:
		m.input.Prompt = "Queue URI: "
	case inputFilter:
		m.input.Prompt = "/"
		m.input.Placeholder = "filter this page"
		m.input.SetValue(m.page().filter)
		m.input.CursorEnd()
	case inputNewPlaylist:
		m.input.Prompt = "New playlist: "
		m.input.Placeholder = "name"
	case inputSearch:
		m.input.Prompt = "Search: "
		m.input.Placeholder = "tracks, artists, albums, playlists"
	}
	return m, m.input.Focus()
}

func (m Model) updateInput(msg tea.KeyMsg) (tea.Model, tea.Cmd) {
	if m.mode == inputFilter {
		return m.updateFilterInput(msg)
	}
	switch msg.String() {
	case "esc", "ctrl+c":
		m.mode = inputNone
		m.input.Blur()
		return m, nil
	case "enter":
		mode := m.mode
		m.mode = inputNone
		m.input.Blur()
		if mode == inputNewPlaylist {
			return m.createPlaylist(m.input.Value())
		}
		if mode == inputSearch {
			return m.startSearch(m.input.Value())
		}
		uri, err := normalizeURI(m.input.Value())
		if err != nil {
			m.setErr(err)
			return m, nil
		}
		if mode == inputPlay {
			return m, m.action(func(ctx context.Context) error { return m.client.Play(ctx, uri, "") })
		}
		m.setNote("Queued: " + uri)
		delete(m.queueOrigins, uri) // typed in, from nowhere to name
		return m, m.action(func(ctx context.Context) error { return m.client.AddToQueue(ctx, uri) })
	}
	var cmd tea.Cmd
	m.input, cmd = m.input.Update(msg)
	return m, cmd
}

// updateFilterInput narrows the current page while the filter is typed.
// Enter keeps the filter, esc drops it.
func (m Model) updateFilterInput(msg tea.KeyMsg) (tea.Model, tea.Cmd) {
	p := m.page()
	switch msg.String() {
	case "esc", "ctrl+c":
		m.mode = inputNone
		m.input.Blur()
		p.filter, p.cursor, p.offset = "", 0, 0
		return m, nil
	case "enter", "down", "up":
		m.mode = inputNone
		m.input.Blur()
		return m, m.fetchLiked()
	}
	var cmd tea.Cmd
	m.input, cmd = m.input.Update(msg)
	if v := m.input.Value(); v != p.filter {
		p.filter, p.cursor, p.offset = v, 0, 0
	}
	return m, cmd
}

// normalizeURI accepts spotify: URIs and open.spotify.com links.
func normalizeURI(s string) (string, error) {
	s = strings.TrimSpace(s)
	if s == "" {
		return "", errors.New("empty URI")
	}
	if strings.HasPrefix(s, "spotify:") {
		return s, nil
	}
	u, err := url.Parse(s)
	if err != nil || !strings.HasSuffix(u.Host, "spotify.com") {
		return "", errors.New("not a Spotify URI or link: " + s)
	}
	parts := strings.Split(strings.Trim(u.Path, "/"), "/")
	if len(parts) > 0 && strings.HasPrefix(parts[0], "intl-") {
		parts = parts[1:]
	}
	if len(parts) < 2 {
		return "", errors.New("cannot parse Spotify link: " + s)
	}
	return "spotify:" + strings.Join(parts, ":"), nil
}
