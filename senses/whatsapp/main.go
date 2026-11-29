// entity-whatsapp: a minimal WhatsApp read-and-reply sidecar for entity, on whatsmeow.
//
//	entity-whatsapp --data <dir> pair   show a QR code; scan it in WhatsApp > Linked devices
//	entity-whatsapp --data <dir>        run: message.in lines on stdout, sends read from stdin
//
// Pairing writes <data>/secrets/whatsapp/{session.db,paired}; `entity run` starts it once paired. Protocol (JSONL):
//
//	stdout: {"kind":"message.in","body":{...}}   a message someone wrote
//	        {"kind":"message.out","body":{...}}  a reply that really went out
//	        {"kind":"hand.done","body":{...}}    a reply that could not go out (ok=false)
//	stdin:  {"chat":"<jid>","text":"..."}        a reply to send (queued by entity-hands)
//
// End of stdin (entity run is gone) stops it. Logs go to stderr.
//
// Ban risk: this is an unofficial client. It only replies in chats that wrote first (within
// 72 h), at human pace (read delay, typing, gaps between sends, an hourly cap). Use a burner
// number first.
package main

import (
	"bufio"
	"context"
	"encoding/json"
	"errors"
	"flag"
	"fmt"
	"math/rand"
	"os"
	"os/signal"
	"path/filepath"
	"strings"
	"sync"
	"syscall"
	"time"

	"github.com/mdp/qrterminal/v3"
	"go.mau.fi/whatsmeow"
	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/store/sqlstore"
	"go.mau.fi/whatsmeow/types"
	"go.mau.fi/whatsmeow/types/events"
	waLog "go.mau.fi/whatsmeow/util/log"
	"google.golang.org/protobuf/proto"
	_ "modernc.org/sqlite"
)

const (
	replyWindow = 72 * time.Hour // only reply in chats that wrote within this
	minGap      = 5 * time.Second
	perHour     = 30
)

var (
	out   = json.NewEncoder(os.Stdout)
	outMu sync.Mutex
)

func emit(kind string, body any) {
	outMu.Lock()
	defer outMu.Unlock()
	_ = out.Encode(map[string]any{"kind": kind, "body": body})
}

func logf(format string, a ...any) {
	fmt.Fprintf(os.Stderr, "%s senses.whatsapp: %s\n", time.Now().Format("15:04:05"), fmt.Sprintf(format, a...))
}

type sidecar struct {
	paired string
	data   string
	client *whatsmeow.Client
	allow  map[string]bool // phone numbers or JIDs; empty = everyone in private chats

	mu    sync.Mutex
	last  map[string]time.Time // chat JID -> last incoming message
	msgID map[string]types.MessageID
	sent  []time.Time
}

func main() {
	data := flag.String("data", filepath.Join(os.Getenv("HOME"), ".entity"), "entity data dir")
	flag.Parse()
	if v := os.Getenv("ENTITY_DATA"); v != "" && !isSet("data") {
		*data = v
	}
	dir := filepath.Join(*data, "secrets", "whatsapp")
	if err := os.MkdirAll(dir, 0o700); err != nil {
		logf("%v", err)
		os.Exit(1)
	}
	paired := filepath.Join(dir, "paired")
	if flag.Arg(0) != "pair" {
		if _, err := os.Stat(paired); err != nil {
			logf("not paired: run `entity setup whatsapp` and scan the QR code")
			os.Exit(1)
		}
	}
	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt, syscall.SIGTERM)
	defer stop()

	dbLog := waLog.Stdout("db", "WARN", false)
	container, err := sqlstore.New(ctx, "sqlite", "file:"+filepath.Join(dir, "session.db")+"?_pragma=foreign_keys(1)&_pragma=busy_timeout(5000)", dbLog)
	if err != nil {
		logf("session store: %v", err)
		os.Exit(1)
	}
	device, err := container.GetFirstDevice(ctx)
	if err != nil {
		logf("device: %v", err)
		os.Exit(1)
	}
	client := whatsmeow.NewClient(device, waLog.Stdout("wa", "WARN", false))

	if flag.Arg(0) == "pair" {
		code := pair(ctx, client)
		_ = os.Chmod(filepath.Join(dir, "session.db"), 0o600)
		if code == 0 {
			_ = os.WriteFile(paired, []byte(time.Now().Format(time.RFC3339)+"\n"), 0o600)
		}
		os.Exit(code)
	}
	if client.Store.ID == nil {
		_ = os.Remove(paired)
		logf("the session is gone: run `entity setup whatsapp` and scan the QR code")
		os.Exit(1)
	}
	s := &sidecar{paired: paired, data: *data, client: client, allow: readAllow(*data), last: map[string]time.Time{}, msgID: map[string]types.MessageID{}}
	s.loadChats()
	client.AddEventHandler(s.onEvent)
	if err := client.Connect(); err != nil {
		logf("connect: %v", err)
		os.Exit(1)
	}
	defer client.Disconnect()
	logf("connected as %s", client.Store.ID.User)

	done := make(chan struct{})
	go s.readStdin(ctx, done)
	select {
	case <-ctx.Done():
	case <-done:
		logf("stdin closed (entity run is gone), stopping")
	}
}

func isSet(name string) (set bool) {
	flag.Visit(func(f *flag.Flag) { set = set || f.Name == name })
	return
}

// pair shows QR codes until one is scanned (or they run out).
func pair(ctx context.Context, client *whatsmeow.Client) int {
	if client.Store.ID != nil {
		logf("already paired as %s (delete secrets/whatsapp/session.db to pair again)", client.Store.ID.User)
		return 0
	}
	qr, err := client.GetQRChannel(ctx)
	if err != nil {
		logf("%v", err)
		return 1
	}
	if err := client.Connect(); err != nil {
		logf("connect: %v", err)
		return 1
	}
	defer client.Disconnect()
	fmt.Fprintln(os.Stderr, "On the phone: WhatsApp > Settings > Linked devices > Link a device, then scan:")
	for evt := range qr {
		switch evt.Event {
		case "code":
			qrterminal.GenerateHalfBlock(evt.Code, qrterminal.L, os.Stderr)
		case "success":
			// Give the phone a moment to finish the handshake before closing.
			time.Sleep(3 * time.Second)
			logf("paired. `entity run` will start WhatsApp from now on.")
			return 0
		default:
			logf("pairing: %s", evt.Event)
		}
	}
	logf("no QR code was scanned; run it again")
	return 1
}

func readAllow(data string) map[string]bool {
	allow := map[string]bool{}
	b, _ := os.ReadFile(filepath.Join(data, "secrets", "whatsapp_allow"))
	for _, f := range strings.Fields(string(b)) {
		allow[strings.TrimPrefix(f, "+")] = true
	}
	return allow
}

func (s *sidecar) chatsFile() string { return filepath.Join(s.data, "senses", "whatsapp.chats.json") }

func (s *sidecar) loadChats() {
	b, err := os.ReadFile(s.chatsFile())
	if err == nil {
		_ = json.Unmarshal(b, &s.last)
	}
}

func (s *sidecar) saveChats() {
	_ = os.MkdirAll(filepath.Dir(s.chatsFile()), 0o700)
	b, _ := json.Marshal(s.last)
	tmp := s.chatsFile() + ".tmp"
	if os.WriteFile(tmp, b, 0o600) == nil {
		_ = os.Rename(tmp, s.chatsFile())
	}
}

func (s *sidecar) allowed(info types.MessageInfo) bool {
	if info.IsFromMe || info.Chat.Server == types.BroadcastServer || info.Chat.Server == types.NewsletterServer {
		return false
	}
	if len(s.allow) == 0 {
		return !info.IsGroup // groups only when listed
	}
	return s.allow[info.Chat.String()] || s.allow[info.Sender.User] || s.allow[info.Sender.ToNonAD().String()]
}

func textOf(m *waE2E.Message) (string, []map[string]any) {
	var media []map[string]any
	add := func(kind, mime string) { media = append(media, map[string]any{"kind": kind, "mime": mime}) }
	switch {
	case m.GetConversation() != "":
		return m.GetConversation(), nil
	case m.GetExtendedTextMessage() != nil:
		return m.GetExtendedTextMessage().GetText(), nil
	case m.GetImageMessage() != nil:
		add("photo", m.GetImageMessage().GetMimetype())
		return m.GetImageMessage().GetCaption(), media
	case m.GetVideoMessage() != nil:
		add("video", m.GetVideoMessage().GetMimetype())
		return m.GetVideoMessage().GetCaption(), media
	case m.GetDocumentMessage() != nil:
		add("document", m.GetDocumentMessage().GetMimetype())
		return m.GetDocumentMessage().GetCaption(), media
	case m.GetAudioMessage() != nil:
		add("voice", m.GetAudioMessage().GetMimetype())
		return "", media
	}
	return "", nil
}

func (s *sidecar) onEvent(evt any) {
	switch v := evt.(type) {
	case *events.Message:
		if !s.allowed(v.Info) {
			return
		}
		text, media := textOf(v.Message)
		if text == "" && len(media) == 0 {
			return // reactions, receipts, protocol messages
		}
		chat := v.Info.Chat.String()
		s.mu.Lock()
		s.last[chat] = time.Now()
		s.msgID[chat] = v.Info.ID
		s.saveChats()
		s.mu.Unlock()
		typ := "private"
		if v.Info.IsGroup {
			typ = "group"
		}
		if media == nil {
			media = []map[string]any{}
		}
		emit("message.in", map[string]any{
			"kind":       "whatsapp",
			"from":       map[string]any{"id": v.Info.Sender.User, "name": v.Info.PushName, "jid": v.Info.Sender.ToNonAD().String()},
			"chat":       map[string]any{"id": chat, "type": typ},
			"text":       text,
			"media":      media,
			"message_id": v.Info.ID,
			"date":       v.Info.Timestamp.Unix(),
		})
	case *events.LoggedOut:
		_ = os.Remove(s.paired)
		logf("logged out by the phone: pair again with `entity setup whatsapp`")
		os.Exit(2)
	case *events.Disconnected:
		logf("disconnected; whatsmeow reconnects by itself")
	}
}

type send struct {
	Chat string `json:"chat"`
	Text string `json:"text"`
}

func (s *sidecar) readStdin(ctx context.Context, done chan struct{}) {
	defer close(done)
	sc := bufio.NewScanner(os.Stdin)
	sc.Buffer(make([]byte, 1<<20), 1<<20)
	for sc.Scan() {
		var m send
		line := strings.TrimSpace(sc.Text())
		if line == "" {
			continue
		}
		if err := json.Unmarshal([]byte(line), &m); err != nil || m.Chat == "" || m.Text == "" {
			s.fail(m, fmt.Errorf("bad send line %q", line))
			continue
		}
		if id, err := s.reply(ctx, m); err != nil {
			s.fail(m, err)
		} else {
			emit("message.out", map[string]any{"kind": "whatsapp", "to": m.Chat, "text": m.Text, "result": map[string]any{"message_id": id}})
		}
	}
}

func (s *sidecar) fail(m send, err error) {
	logf("send failed: %v", err)
	emit("hand.done", map[string]any{"hand": "message.out", "ok": false, "error": err.Error(),
		"action": map[string]any{"hand": "message.out", "via": "whatsapp", "chat": m.Chat, "text": m.Text}})
}

// reply sends one message the way a person would: only into a chat that wrote recently,
// after a pause, marked read, with typing shown for about as long as typing takes.
func (s *sidecar) reply(ctx context.Context, m send) (types.MessageID, error) {
	jid, err := types.ParseJID(m.Chat)
	if err != nil {
		return "", err
	}
	s.mu.Lock()
	last, ok := s.last[jid.String()]
	lastID := s.msgID[jid.String()]
	now := time.Now()
	recent := s.sent[:0]
	for _, t := range s.sent {
		if now.Sub(t) < time.Hour {
			recent = append(recent, t)
		}
	}
	s.sent = recent
	var wait time.Duration
	if n := len(s.sent); n > 0 {
		wait = minGap - now.Sub(s.sent[n-1])
	}
	count := len(s.sent)
	s.mu.Unlock()
	if !ok || now.Sub(last) > replyWindow {
		return "", errors.New("refused: entity only replies in chats that wrote in the last 72 h")
	}
	if count >= perHour {
		return "", fmt.Errorf("refused: %d messages sent in the last hour", count)
	}
	pause := time.Duration(2000+rand.Intn(3000))*time.Millisecond + max(wait, 0)
	time.Sleep(pause)
	if lastID != "" {
		_ = s.client.MarkRead(ctx, []types.MessageID{lastID}, time.Now(), jid, jid)
	}
	_ = s.client.SendChatPresence(ctx, jid, types.ChatPresenceComposing, types.ChatPresenceMediaText)
	typing := time.Duration(len([]rune(m.Text))) * time.Second / 6
	time.Sleep(min(max(typing, 2*time.Second), 12*time.Second))
	_ = s.client.SendChatPresence(ctx, jid, types.ChatPresencePaused, types.ChatPresenceMediaText)
	resp, err := s.client.SendMessage(ctx, jid, &waE2E.Message{Conversation: proto.String(m.Text)})
	if err != nil {
		return "", err
	}
	s.mu.Lock()
	s.sent = append(s.sent, time.Now())
	s.mu.Unlock()
	return resp.ID, nil
}
