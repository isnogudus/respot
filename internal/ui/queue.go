package ui

import (
	"context"
	"errors"

	tea "github.com/charmbracelet/bubbletea"

	"github.com/isnogudus/respot/internal/api"
)

// queueMsg answers asking the daemon for the play order.
type queueMsg struct {
	q   *api.Queue
	err error
}

func (m Model) fetchQueue() tea.Cmd {
	if m.queueUnavailable {
		return nil
	}
	c := m.client
	return func() tea.Msg {
		ctx, cancel := context.WithTimeout(context.Background(), requestTimeout)
		defer cancel()
		q, err := c.Queue(ctx)
		return queueMsg{q: q, err: err}
	}
}

func (m Model) applyQueue(msg queueMsg) (tea.Model, tea.Cmd) {
	switch {
	case errors.Is(msg.err, api.ErrQueueUnavailable):
		m.queueUnavailable, m.queue = true, nil
	case msg.err == nil:
		m.queue = msg.q
	}
	return m, nil
}

// syncQueue asks for the play order again when the playing track is not the
// one it names: the daemon raises the queue event for that too, but an
// older one without it still shows a queued track this way.
func (m Model) syncQueue() tea.Cmd {
	cur := m.currentURI()
	if cur == "" || (m.queue != nil && m.queue.Current != nil && m.queue.Current.URI == cur) {
		return nil
	}
	return m.fetchQueue()
}

// fromQueue reports whether the playing track is an entry of the user's
// queue rather than of the context, which plays on after it.
func (m Model) fromQueue() bool {
	q := m.queue
	return q != nil && q.Current != nil && q.Current.Provider == "queue" && q.Current.URI == m.currentURI()
}

// queuedFrom names where respot queued the playing track from, or "".
func (m Model) queuedFrom() string {
	return m.queueOrigins[m.currentURI()]
}

// noteQueued remembers where tracks were queued from, to say so while they
// play.
func (m *Model) noteQueued(from string, uris ...string) {
	if from == "" {
		return
	}
	if m.queueOrigins == nil {
		m.queueOrigins = map[string]string{}
	}
	for _, uri := range uris {
		m.queueOrigins[uri] = from
	}
}

// pageName names the top page as the place a track was queued from.
func (m Model) pageName() string {
	p := m.page()
	switch {
	case p.nowPlaying() && m.fromQueue():
		return ""
	case p.nowPlaying():
		return m.contextName()
	case len(p.sets) > 0:
		return m.listName(p)
	}
	return p.title
}

// playingFrom says where the playing track comes from: its context, or the
// queue and the context that plays on after it.
func (m Model) playingFrom() string {
	name := m.contextName()
	if !m.fromQueue() {
		if name == "" {
			return ""
		}
		return "from " + name
	}
	s := "from the queue"
	if from := m.queuedFrom(); from != "" {
		s += " (" + from + ")"
	}
	if name != "" {
		s += ", then " + name
	}
	return s
}

// nowPlayingLabel is the Now playing title with where the track comes from.
func (m Model) nowPlayingLabel() string {
	label := "Now playing"
	switch name := m.contextName(); {
	case m.fromQueue() && name != "":
		label += " · queue, then " + name
	case m.fromQueue():
		label += " · queue"
	case name != "":
		label += " · " + name
	}
	return label
}
