# Weekday Zoom meditation

Status: deployed to backdesk with a sample recording and a disabled timer. Zoom rejected the automated web client with “Automated bots aren’t allowed to join this meeting.” The web client is blocked and cannot run this session. The official Meeting SDK route requires authorization in the meeting owner’s developer account and has not yet been implemented or tested.

The organizer requested Monday–Friday playback beginning at 5:55 AM, five minutes before the 6:00 AM session. The time zone and whether 5:55 means the video begins then still need confirmation. The server, meeting link, meeting settings, and recording are needed to implement and test the actual media and join workflow. Never commit Zoom credentials, meeting links, or recordings to this repository.

## Check the recording

Install FFmpeg/ffprobe and Python 3. Then run:

```sh
python3 preflight.py /path/to/recording.mp4 --basic --lead-minutes 3 --discussion-minutes 0
```

Set lead time and discussion to the actual plan; omit `--basic` if the account is paid. This reports codecs, duration, and whether the planned occupancy exceeds the usual 40-minute limit. Passing the check does not verify playback quality, permissions, connection, or Zoom account limits. Allow additional time for unexpected delays.

## Technical findings

- [Zoom's native recorded-video sharing](https://support.zoom.com/hc/en/article?id=zm_kb&sysparm_article=KB0064733) lists Windows and macOS, not Linux. Screen sharing and computer sound availability must be tested on the actual Linux client and audio system.
- [Zoom Basic time limits](https://support.zoom.com/hc/en/article?id=zm_kb&sysparm_article=KB0067966) normally apply at 40 minutes even when the meeting starts without the host.
- Zoom's [Linux Meeting SDK](https://developers.zoom.us/docs/meeting-sdk/linux/default-ui/advanced-features/raw-data/) supports raw media features and requires PulseAudio for raw audio. It needs SDK credentials and real testing; access and meeting permissions are not established yet. [External SDK bot access](https://developers.zoom.us/docs/meeting-sdk/auth/obf/) has app review and authorization requirements and may require the associated user to be present. An SDK app created on the meeting owner's own account has a different authorization path.
- Browser automation, Linux desktop automation, and SDK-based sending all have different setup and reliability costs. Select and validate a backend against the actual server and meeting before installing an unattended schedule.

## Required end-to-end acceptance test

Use a separate participant device to confirm meeting entry, visibility, clear synchronized audio, microphone/camera/chat access, correct scheduled start, discussion, automatic departure, and at least two repeated runs. Test waiting room, join-before-host, session expiry, and recovery from a failed join. Do not use the production schedule until this passes.

## Experimental runnable prototype

This prototype sends the recording as the browser participant's **camera and microphone**, not as a Zoom screen share. Participants can use their own microphones and chat, but the video appears as a participant tile and quality may differ from a screen share. It uses an injected browser media source and Zoom's web controls; neither has been verified with Zoom, and UI changes, bot detection, authentication, waiting rooms, audio processing, or browser restrictions may prevent it from working. It is **not yet a dependable unattended solution**. A full real-meeting test is required.

The code starts playback at the configured time after confirming visible camera and microphone controls, fails on late start or detected disconnection/stall, and requests departure after discussion. It does not verify what participants actually see or hear, does not automatically recover a failed call, and does not send failure notifications. Inspect `journalctl -u meditation.service` after every test. Playback cannot safely resume after an interruption without a design decision about seeking and timing.

### Set up on Ubuntu (prototype)

These commands assume a dedicated machine, sudo access, and an existing Zoom meeting that permits browser participants. Review scripts before running. Install the operating-system dependencies and copy this directory to the server:

```sh
sudo apt-get update
sudo apt-get install -y python3 python3-venv ffmpeg xvfb xauth
sudo useradd --system --user-group --home-dir /opt/zoom-meditation --shell /usr/sbin/nologin meditation
sudo mkdir -p /opt/zoom-meditation /etc/zoom-meditation
sudo cp -a . /opt/zoom-meditation/
sudo chown -R meditation:meditation /opt/zoom-meditation
sudo -u meditation python3 -m venv /opt/zoom-meditation/.venv
sudo -u meditation /opt/zoom-meditation/.venv/bin/pip install -r /opt/zoom-meditation/requirements.txt
sudo -u meditation env HOME=/opt/zoom-meditation PLAYWRIGHT_BROWSERS_PATH=/opt/zoom-meditation/browsers /opt/zoom-meditation/.venv/bin/playwright install chromium
sudo /opt/zoom-meditation/.venv/bin/playwright install-deps chromium
sudo -u meditation /opt/zoom-meditation/make-mock.sh /opt/zoom-meditation/mock.mp4
sudo cp config.example.json /etc/zoom-meditation/config.json
sudo chown root:meditation /etc/zoom-meditation/config.json
sudo chmod 640 /etc/zoom-meditation/config.json
```

Edit `/etc/zoom-meditation/config.json` with the meeting number, passcode, recording path and actual time zone. Keep this file private; the meeting passcode is stored in it. The example 5:55 AM time is a provisional interpretation. The built-in 60-second mock uses a test pattern and tone. Use `preflight.py` to check the recording and account limit.

Install the service, but **do not enable the timer until supervised tests pass**:

```sh
sudo cp systemd/meditation.service systemd/meditation.timer /etc/systemd/system/
sudo systemctl daemon-reload
sudo systemctl start meditation.service
sudo journalctl -u meditation.service -n 100 --no-pager
```

The service starts only near the configured playback time. For an immediate supervised test instead, run:

```sh
sudo -u meditation env HOME=/opt/zoom-meditation PLAYWRIGHT_BROWSERS_PATH=/opt/zoom-meditation/browsers xvfb-run -a /opt/zoom-meditation/.venv/bin/python /opt/zoom-meditation/meditation.py --config /etc/zoom-meditation/config.json --now
```

Join the same meeting from a second device and check the full acceptance list above. Once tests pass, set both the configuration time zone and the `OnCalendar` time zone in the timer to the group's confirmed zone, and set the timer to join a few minutes before playback. Confirm the host permits joining without a human, disable or configure waiting room appropriately, and keep the meeting passcode enabled. Then `sudo systemctl daemon-reload && sudo systemctl enable --now meditation.timer`. Check `systemctl list-timers meditation.timer` and the journal. Re-test after Zoom or Chromium updates. The timer intentionally does not catch up missed runs after downtime.

## Live test finding (2026-12-07)

Backdesk reached the actual meeting sign-in page and Zoom blocked the automated web client. Zoom states that [web bot protection cannot be turned off](https://support.zoom.com/hc/en/article?id=zm_kb&sysparm_article=KB0088381). The intended path is the official Meeting SDK created and authorized under the meeting owner’s Zoom account. The official headless sample has been cloned on backdesk, but SDK binaries and credentials are still required. The timer remains disabled.

The user confirmed 05:55 ET, Monday–Friday. The separate invitation says the meeting runs 06:30–07:00. If the account is Zoom Basic, starting at 05:52 normally exhausts the 40-minute meeting limit around 06:32, before the advertised end; verify the account plan and timing before enabling the timer.

## Prepare a recording

`prepare_media.py` converts a recording to 640×360 H.264/AAC at 15 fps with 48 kHz mono sound, checks both streams and duration, and refuses to overwrite an existing output. On backdesk, `mock-ready.mp4` was generated and verified. Example:

```sh
python3 prepare_media.py /path/to/recording.mp4 /path/to/recording-ready.mp4
python3 preflight.py /path/to/recording-ready.mp4 --basic
```

This only prepares media. The officially supported SDK sender is not built yet: the SDK download, app credentials, actual sender implementation, integration tests, and live meeting verification remain outstanding. Zoom sign-in reached an email verification challenge. The web-client service is disabled and has a condition preventing accidental startup.
