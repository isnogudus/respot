package api

import (
	"context"
	"errors"
	"net/http"
)

// ErrQueueUnavailable is returned when the daemon cannot list the play order.
var ErrQueueUnavailable = errors.New("the daemon cannot list the queue")

// QueueEntry is one entry of the play order.
type QueueEntry struct {
	URI string `json:"uri"`
	// Provider is where the entry comes from: "queue", "context" or
	// "autoplay".
	Provider string `json:"provider"`
	Track    *Track `json:"track"`
}

// Queue is the play order around the current track.
type Queue struct {
	Prev    []QueueEntry `json:"prev_tracks"`
	Current *QueueEntry  `json:"track"`
	Next    []QueueEntry `json:"next_tracks"`
}

// Queue returns the play order, or nil when there is no active session.
func (c *Client) Queue(ctx context.Context) (*Queue, error) {
	var q Queue
	code, err := c.do(ctx, http.MethodGet, "/player/queue", nil, &q)
	switch {
	case code == http.StatusNotFound:
		return nil, ErrQueueUnavailable
	case err != nil:
		return nil, err
	case code == http.StatusNoContent:
		return nil, nil
	}
	return &q, nil
}
