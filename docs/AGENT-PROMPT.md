# Prompt for AI agents: build a new Panelin5K sender or receiver

Copy everything in the block below into your coding agent (Claude Code, Copilot, Codex, ...) with this repository checked out. Replace the two `<...>` placeholders.

````text
You are extending Panelin5K ("Panel Link 5K"): an open-source (GPL-3.0) system that turns a 27" 5K iMac (tested: 2017 iMac18,3
and 2019 iMac19,1; 5120x2880 @ 60 Hz) into an external display over a Thunderbolt network link. A SENDER captures the
screen of the working machine; a RECEIVER runs on the iMac and presents it. They meet only at a wire
protocol. Your job: implement a new <sender | receiver> for <target OS / distro / hardware>.

READ FIRST, in this order, before writing code:
1. README.md                      what exists, how it is installed
2. docs/ARCHITECTURE.md           how the parts fit together
3. PROTOCOL.md                    the wire contract (authoritative; discovery, pairing, handshake,
                                  frame/tile format, audio, control messages, versions)
4. protocol/c/panelin5k_proto.h   constants and structs; protocol/gen_vectors.py and protocol/vectors/
                                  golden vectors (every implementation must pass all of them)
5. docs/other-distros.md, docs/KERNEL-UPDATE.md, docs/macos-receiver.md, docs/install/*
6. The closest existing implementation to copy the shape of:
   - sender:   macos/sender/ (Swift), linux/sender/ (Rust), windows/ (Rust; read windows/CLAUDE.md)
   - receiver: linux/receiver/ (Rust, KMS/Wayland/EGL), macos/receiver/ (Swift, Metal)
   - mocks:    linux/tools/mock-sender, macos/tools/mock-receiver
7. CLAUDE.md, CONTRIBUTING.md     working rules and quality bar

WHAT YOU MUST IMPLEMENT
Sender: mDNS browse for _panelin5k._tcp (fallback _omarclink._tcp) on the Thunderbolt interface only;
pairing and key storage; authenticated/encrypted session per PROTOCOL.md; screen capture -> NV12 tiles,
send only changed tiles; keyframe/refresh handling; audio capture and send; brightness/volume messages
both ways; connect/disconnect and an auto-connect setting (default on); a small UI or CLI to control it.
Receiver: mDNS advertise on the Thunderbolt interface only; listeners bound to that interface; pairing
(code) and key storage; session handling and liveness; tile assembly with validation; present at the
display refresh rate; audio playback; brightness/volume handling; clean teardown on disconnect.

RULES
- The protocol is the contract. Do not change it casually. If you must, update PROTOCOL.md,
  protocol/c/panelin5k_proto.h and protocol/gen_vectors.py together, regenerate protocol/vectors/ and
  bump PL_PROTO_VERSION if the change is incompatible.
- Keep wire magics (PLCHAN01, PLFR, PLAU) and KDF labels unchanged.
- Put new code in its own directory (e.g. linux/distro/<name>; `windows/`, `macos/` and `linux/` exist already); do not edit other
  platforms' code. If you need something from them, open an issue.
- Never commit compiled kernel modules or binaries. The 5K kernel patches are GPL-2.0, source only.
- Copy no code from other projects without attribution in THIRD_PARTY_NOTICES.md and a compatible licence.
- Listen/connect only on the Thunderbolt interface; never expose the control port elsewhere.

HOW TO PROVE IT WORKS (do all, in this order)
1. Pass every golden vector in your implementation's own unit tests; run
   `python3 protocol/gen_vectors.py --check` to confirm the vectors are in sync.
2. Receiver: run linux/tools/mock-sender (or build it) against your receiver and show the stats
   (frames received, skipped, fps, latency). Sender: run macos/tools/mock-receiver or the Linux
   receiver in loopback against your sender.
3. Test pairing, wrong-code rejection, disconnect/reconnect, cable pull, and a static screen
   (text must be pixel-exact).
4. Measure fps and end-to-end latency under full motion; state hardware, commit and method in
   the pull request. Targets: 5120x2880 @ 60 fps, latency < 30 ms.
5. Write docs/install/<your-component>.md (install, uninstall, troubleshooting) and add a row to the
   status table in README.md.

WORK STYLE: first write a short plan listing the files you will create and the protocol messages each
handles; implement in small commits on a branch; run the tests after each step; report anything in
PROTOCOL.md that is ambiguous instead of guessing.
````

## Tips for the human
- Start with the receiver or sender that matches your hardware, and test against the mocks before using real hardware.
- Open a pull request with the measurements file; unmeasured claims will be asked for evidence.
