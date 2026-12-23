# Contributing to Panelin5K

Thanks for helping. Short version: read [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md), [PROTOCOL.md](PROTOCOL.md) and [CLAUDE.md](CLAUDE.md), keep to the protocol, test against the mocks, measure.

## Ground rules
- **Protocol changes** touch `PROTOCOL.md`, `protocol/c/panelin5k_proto.h`, `protocol/gen_vectors.py` and the regenerated `protocol/vectors/` together, in one PR. Bump `PL_PROTO_VERSION` for incompatible changes. `python3 protocol/gen_vectors.py --check` must pass.
- **Each platform lives in its own directory** (`macos/`, `linux/`, `windows/`, or a new one). Don't edit another platform's code in a drive-by; open an issue.
- **Test against the mocks** (`linux/tools/mock-sender`, `macos/tools/mock-receiver`) before needing real hardware.
- **Measure, don't guess.** Performance claims state hardware, commit and method in the pull request. Targets: 5120×2880 @ 60 fps, < 30 ms end to end, pixel-exact static text.
- **Licences.** Project code is GPL-3.0-only ([LICENSE](LICENSE)). Kernel patches are GPL-2.0-only and ship as source; never commit `.ko` files or kernel binaries. Code taken from elsewhere needs a compatible licence and an entry in `THIRD_PARTY_NOTICES.md`.
- No secrets, pairing keys or personal paths in commits.

## Licensing your contribution
By submitting a contribution you confirm that you have the right to submit it, you license it under the GNU General Public License v3.0 (`GPL-3.0-only`), and you additionally grant Joachim Seidl a perpetual, worldwide, royalty-free, irrevocable right to use, change, sublicense and relicense it under other terms, including proprietary and commercial ones. This second grant is what lets the author ship the official paid app (see [COMMERCIAL-LICENSE.md](COMMERCIAL-LICENSE.md)). You keep your copyright; the code stays available to everyone under GPL-3.0.

## Building and testing
```sh
python3 protocol/gen_vectors.py --check               # golden vectors in sync
(cd macos/sender/Panelin5KSender && swift test)       # macOS sender
(cd macos/receiver/Panelin5KReceiver && swift test)   # macOS receiver
(cd linux/sender && cargo test)                       # Linux sender
(cd linux/receiver && cargo test)                     # Linux receiver
(cd linux/files && cargo test)                        # file exchange (used by the Linux and Windows senders)
for t in linux/tools/test-*.sh; do bash "$t"; done    # installer and hook tests, no root needed
(cd windows && cargo test --locked)                   # Windows sender, on Windows 11
linux/tools/licenses.sh check                         # licences of the Linux crates (cargo-deny)
(cd windows && cargo deny check licenses)             # licences of the Windows crates
```
The Linux sender's `planner`, `convert`, `pacer`, `latency` and `stream` are compiled into the Windows sender too: after
changing one of them, run the Windows tests as well, or say in the pull request that you could not.

## Adding a sender or receiver
Use the prompt in [docs/AGENT-PROMPT.md](docs/AGENT-PROMPT.md) with an AI agent, or follow the same steps by hand. Add an install guide under `docs/install/` and a row in the README status table.

## Pull requests
Small, focused commits; describe what you tested and on which hardware. Use the existing code style of the directory you edit.

This repository is published from the maintainers' development repository. An accepted pull request is applied there and
appears here with the next update, so it may show up as part of a larger commit instead of being merged as is.
