# Testing and diagnostics

Run commands from the repository root after `nix develop`:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace --all-features
nix flake check
cargo run -- test --guest ipc --repeat 3
cargo run -- test --guest ipc --no-build --cycles 3
cargo run -- test --guest ipc --ipc-case malformed --no-build
cargo run -- test --guest ipc --ipc-case peer-failure --no-build
cargo run -- test --guest hermit
cargo run -- test --guest linux
cargo run -- test --guest block --disk-mib 16 --memory-mib 128 --cycles 2
cargo run -- test --guest block --disk-mib 16 --disk-access ro --cmdline ' -- --read-only'
cargo run -- test --guest block --cmdline ' -- --no-device'
```

The fork formatters use the same pinned nightly as the kernel:

```sh
nix develop .#hermit -c cargo fmt --manifest-path vendor/hermit-kernel/Cargo.toml --all --check
nix develop .#hermit -c cargo fmt --manifest-path vendor/rust-vmm-xen/Cargo.toml --all --check
```

The normal IPC test checks receive timeout, running-clock progress, busy grant
revocation, 83 typed requests, masked/repeated notifications, both full queues,
blocking response backpressure, cancellation framing and clean shutdown. Fault
scenarios must still end in clean Hermit shutdown; intentional peer exit 42 is
expected only for the peer-failure case.

These negative tests **must exit nonzero**, retain diagnostics and leave no VM:

```sh
cargo run -- test --guest hermit --no-build --cmdline ' -- --panic'
cargo run -- test --guest hermit --no-build --cmdline ' -- --hang' --timeout 5
cargo run -- test --guest ipc --no-build --expect DELIBERATELY_MISSING
cargo run -- reset
```

`test --kernel PATH --guest hermit --no-build` tests another ELF. For a custom
application with different markers, use `--guest linux --kernel PATH --initrd
none --expect YOUR_MARKER --no-build`; the generic lifecycle checker still
requires real Xen PVH and clean poweroff. The built-in Hermit mode deliberately
requires all boot-fixture assertions. Do not use `--no-build` after source edits
unless intentionally testing a previously built image.

Each run has `.lab/runs/<UTC>-<pid>/summary.json`; `.lab/latest` identifies the
latest directory. QEMU stdout/stderr/status, serial console, QMP/RPC transcripts,
Xen logs, dom0 journal, guest ELF/hash, peer binary/hash, and best-effort vCPU
registers/symbolization are retained. `cycle-N/` contains per-guest lifecycle,
console, peer exit status, assertions, idle samples and latency measurements.
Failed runs retain evidence before bounded teardown. `logs` reads the summary;
`reset` stops verified laboratory processes without deleting diagnostic history.

Warm cycles preserve Xen/dom0 but recreate guest resources. They run the same
input ELF for a bounded batch; an interactive daemon supporting rebuilds between
commands is not implemented. Cold runs remain the isolation gate.

Historical measurements on the development AMD nested-KVM host were 22–23 s
cold, 3.4–3.5 s warm (including a deliberate 2 s idle sample), median RTT 148–258 µs,
and 0.0% sampled idle CPU. These are not guarantees. xentop memory measures domain
allocation, not live Rust heap usage; xl CPU-time resolution is coarse. Fresh
summaries contain the measurements from the actual test environment.

Generated logs, evidence and binaries are ignored. Only deterministic test source
belongs in Git. The Python dom0 RPC helper executes bounded argv requests; all
lab lifecycle, assertions and result handling remain in Rust.

## External Hermit services

Applications keep their protocol, trusted peer and policy assertions in their own
repository. The generic controller accepts a previously built Hermit ELF and a
static Linux peer:

```sh
cargo run -- test --guest service --kernel /path/to/kernel.elf \
  --peer /path/to/static-peer --expect SERVICE_PASS --peer-expect PEER_PASS \
  --cycles 2
```

The guest publishes the existing `XEN_IPC_OFFER port=... grant=... session=...`
line. The peer receives `DOMID PORT GRANT SESSION CASE` arguments and must exit
zero and print its expected marker. `--ipc-case peer-failure` instead expects
peer exit 42 and still requires clean guest shutdown and grant/map release.
The authority is the disposable dom0 endpoint; the console offer alone does not
authenticate an arbitrary domain. The controller retains both input binaries and
hashes, validates real PVH, PV clock/events, blocked idle CPU, clean poweroff and
resource release, and reuses Xen/dom0 for warm cycles. Application assertions
belong in the supplied peer; the built-in `ipc` fixture retains its stronger
fixture-specific checks. `--no-build` skips rebuilding the outer lab only when
its previously built image is intentionally being reused.

## Raw block devices

The optional `--disk-mib` attaches one disposable VBD, created inside dom0, to
any test guest. `--disk-access ro` exercises backend-enforced write rejection.
`--memory-mib` sets a bounded explicit guest allocation, recorded against the
paused Xen domain. The block fixture checks boundary sectors, ring wrap,
flush/close, and coexistence with an independently owned IPC endpoint. It does
not provide a filesystem, encryption, application storage policy or production
disk provisioning. Those remain the consuming project's responsibilities.

The guest block API accepts exactly one device and one outstanding operation.
It uses a fixed private bounce page, distinct block/IPC grant references and a
single shared grant-table mapping. Failed I/O poisons further access; failed
revocation quarantines pages until domain destruction. Reopening requires a
fresh domain. A backend must implement cache flush for durable publication.

## Xen protocol verification

Use an explicitly prepared Verus distribution matching `verus.json`:

```sh
HERMIT_XEN_VERUS_ROOT=/path/to/verus-x86-linux cargo run -- verify
```

The command checks the release identity and verifies the executable
`xen-store-protocol` and `xen-net-protocol` crates and their proof dependencies
with their reviewed locked manifests.
Ordinary builds compile the same bodies with ghost code erased. The crate's lock
matches the kernel's proof-macro dependencies. Source contracts specify exact
request/reply byte correspondence, state failure behavior, finite parser work
and ring plans; runtime I/O assumptions are documented beside the Hermit adapter.
The callback and raw Xen effects remain unverified. This is not a proof of Xen,
interrupts, physical mappings or the complete block/network driver.

The block frontend uses the shared `xen::io::store` guest client for discovery
and negotiation. Its host tests cover protocol-sized streaming, asynchronous
watch dispatch, transaction errors and poisoned connections. Hermit supplies
exclusive connection ownership and absolute exchange deadlines. The runtime retains one connection across kernel device handles. Concurrent or
reentrant exchanges return Busy instead of spinning across a sleeping owner.
Transaction scopes explicitly commit/abort under one absolute deadline; uncertain
cleanup quarantines the stream. Watch hints are coalesced in a bounded mailbox,
and a dropped subscription remains charged until acknowledged removal or domain
teardown. Block XenBus waits use these watches rather than timed polling.

The block fixture explicitly enables `xen-store-selftest`; normal application
kernels do not. Its acceptance markers cover shared handles/reentry, committed
and aborted visibility, notification/removal and replacement subscriptions. The upstream `xen-store` crate uses Unix sockets and threads
and therefore is not the Hermit guest adapter.


## Raw netfront Ethernet fixture

Build the explicit network fixtures and lab image, then run:

```sh
nix build .#lab .#hermit-netfront .#net-peer --no-link
cargo run -- test --guest netfront --cycles 2
```

The controller binds a Linux AF_PACKET peer to a dedicated native netback vif
before unpausing Hermit. It records the standard hotplug acknowledgement without
attaching a bridge or configuring an IP route. Both peers compare 600 varied
Ethernet frames across multiple ring rotations, and acceptance requires explicit
XenBus close, grant withdrawal and a successful peer exit. The guest has one
netfront attachment per boot; this fixture does not establish reconnect,
netback/multiple-client acceptance or firewall forwarding.

The netif core verifies native descriptor byte correspondence and bounds,
frontend counter ownership/occupancy and rollover, exact toolstack link matching,
volatile interface admission/retirement and page-loan transitions. TX completion
never permits buffer reuse before successful revoke. Idle RX loans have no
packet-arrival deadline; completion starts a bounded reclamation budget. A
stalled map is quarantined rather than spun on in the data path. Clock, Xen,
volatile copying, atomics, event channels and the driver-to-page correspondence
remain explicit trusted effects; kernel compilation alone proves no live packet
exchange. Ordinary Nix ring checks also execute both cores' host tests.
