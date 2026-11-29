package main

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"go.mau.fi/whatsmeow/proto/waE2E"
	"go.mau.fi/whatsmeow/types"
	"google.golang.org/protobuf/proto"
)

func info(chat, sender types.JID, fromMe bool) types.MessageInfo {
	return types.MessageInfo{MessageSource: types.MessageSource{Chat: chat, Sender: sender, IsFromMe: fromMe, IsGroup: chat.Server == types.GroupServer}}
}

func TestWhoGetsIn(t *testing.T) {
	ada := types.NewJID("15550001111", types.DefaultUserServer)
	group := types.NewJID("123-456", types.GroupServer)
	s := &sidecar{allow: map[string]bool{}}
	if !s.allowed(info(ada, ada, false)) {
		t.Fatal("private chat without allow list gets in")
	}
	if s.allowed(info(ada, ada, true)) {
		t.Fatal("own messages are never sensed")
	}
	if s.allowed(info(group, ada, false)) {
		t.Fatal("groups stay out unless listed")
	}
	if s.allowed(info(types.StatusBroadcastJID, ada, false)) {
		t.Fatal("status updates stay out")
	}
	s.allow = map[string]bool{"15550002222": true}
	if s.allowed(info(ada, ada, false)) {
		t.Fatal("allow list excludes others")
	}
}

func TestAllowFileAndText(t *testing.T) {
	d := t.TempDir()
	os.MkdirAll(filepath.Join(d, "secrets"), 0o700)
	os.WriteFile(filepath.Join(d, "secrets", "whatsapp_allow"), []byte("+15550001111\n123-456@g.us\n"), 0o600)
	a := readAllow(d)
	if !a["15550001111"] || !a["123-456@g.us"] {
		t.Fatalf("allow: %v", a)
	}
	if txt, _ := textOf(&waE2E.Message{Conversation: proto.String("hi")}); txt != "hi" {
		t.Fatal(txt)
	}
	txt, media := textOf(&waE2E.Message{ImageMessage: &waE2E.ImageMessage{Caption: proto.String("look"), Mimetype: proto.String("image/jpeg")}})
	if txt != "look" || media[0]["kind"] != "photo" {
		t.Fatal(txt, media)
	}
}

func TestRepliesOnlyIntoChatsThatWrote(t *testing.T) {
	s := &sidecar{last: map[string]time.Time{}, msgID: map[string]types.MessageID{}}
	_, err := s.reply(context.Background(), send{Chat: "15550001111@s.whatsapp.net", Text: "hi"})
	if err == nil || !strings.Contains(err.Error(), "only replies") {
		t.Fatalf("cold message must be refused, got %v", err)
	}
	s.last["15550001111@s.whatsapp.net"] = time.Now().Add(-100 * time.Hour)
	if _, err := s.reply(context.Background(), send{Chat: "15550001111@s.whatsapp.net", Text: "hi"}); err == nil {
		t.Fatal("stale chat must be refused")
	}
	s.last["15550001111@s.whatsapp.net"] = time.Now()
	for i := 0; i < perHour; i++ {
		s.sent = append(s.sent, time.Now())
	}
	if _, err := s.reply(context.Background(), send{Chat: "15550001111@s.whatsapp.net", Text: "hi"}); err == nil || !strings.Contains(err.Error(), "last hour") {
		t.Fatalf("hourly cap, got %v", err)
	}
}
