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
`xen-guest-core`, `xen-store-protocol` and `xen-net-protocol` crates and their proof dependencies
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


## Native Ethernet and lifecycle fixtures

Prepare the network artifacts together, then run the distinct scenarios:

```sh
nix build .#lab .#hermit-netfront .#net-peer .#hermit-netback .#net-control .#hermit-net-hostile --no-link
cargo run -- test --guest netfront --cycles 2
cargo run -- test --guest netfront --net-case retain-grant
cargo run -- test --guest netback
cargo run -- test --guest netback --net-case counter-overrun
```

Netfront exchanges 600 varied Ethernet frames per attachment with an unmodified
Linux netback driver, closes and withdraws every grant, then reconnects for a
second complete exchange in the same guest. The retained-grant case deliberately
keeps a TX mapping alive after acknowledgement: deadline failure must prohibit
page reuse or reopening, and the peer explicitly withdraws its diagnostic map.

Netback uses ordinary Linux netfront drivers in two simultaneous guests, while
one paused guest retains a pending lease and a hostile frontend violates either
negotiated flags or ring occupancy. Work and retained resources are bounded per
client. The controller tests admission exhaustion and quarantine retention,
retires usable leases, then creates a fresh Linux guest with a previously used
actual Xen domain ID. A stale local handle must be rejected after the mapping
slot is reused, and the new guest must complete its own 600-frame exchange.

The native domain-creation helper binds the exact lab Xen SDK and calls upstream
libxl with native JSON produced by `xl create -n`. It selects a requested free
ID and honors libxl's default 60-second recent-ID exclusion before reuse; it
does not patch the hypervisor allocator or replace Xen/libxl. The trusted
controller observes actual toolstack identity, authorizes that exact frontend,
and confirms retirement before destruction or recreation. A domid alone is not
an incarnation; production Qubes lifecycle integration must enforce the same
lease boundary. A quarantined peer's ID remains reserved until backend teardown.
The minimal driver guest has no Linux hotplug daemon. After positive resource
release and exact Closed/frontend-record checks, the trusted lab controller
removes that lease's backend record, fulfilling libxl's driver-domain hotplug
cleanup contract before destroying the frontend. Production lifecycle integration
must supply that cleanup through its existing authority as well.

All network fixtures use isolated native interfaces without a bridge, route or
IP forwarding. Codec/counter/resource/lifecycle proofs execute production bodies;
Xen, physical mappings/coherence, volatile/atomic effects, events, scheduling and
adapter-to-resource correspondence remain explicit trusted boundaries. Fixture
mutation hooks compile only with `xen-net-selftest` and intentionally manufacture
invalid remote input; they are absent from normal kernels. The `lab` transport
feature similarly exposes only explicit diagnostic grant retention to lab tools.

`xen-guest-core` shares fixed slot charging, nonreused scoped identities and safe
retirement between IPC and netif. Runtime origins are stable single-use Rust
objects; ordinary claims cannot construct a runtime token. Clipboard's application
admission and heap ledgers retain their separate responsibilities. Nix ring checks
also run the standalone cores' host tests. Keep ordinary IPC/block regressions
alongside these scenarios; source snapshots and machine-readable evidence must
identify the exact parent and all fork sources being exercised.

Clipboard's existing core/service host regressions can use an isolated projection
of those source crates and the candidate `xen-transport`, without changing the
Airlock checkout or its pin. Record the original Airlock revision/diff and the
projected source hashes with that receipt. Native clipboard checks and the live
multi-endpoint IPC scenarios cover their respective boundaries; they do not
establish GUI behavior or a physical Airlock deployment. A later pin/deployment
still follows Airlock's whole-machine approval and verification workflow.
