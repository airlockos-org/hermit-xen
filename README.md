# hermit-xen

Hermit applications can boot directly on Xen as single-vCPU x86_64 PVH guests.
Xen loads one ELF containing the Rust application and the Hermit kernel. This
repository builds that ELF with experimental forks of the Hermit kernel and
rust-vmm Xen libraries and provides a lab for testing it against Linux guests.

One downstream use is a Qubes clipboard service (`sys-clipboard`) tested with
24 MiB of guest RAM. A separate `sys-firewall` implementation uses Hermit to
route traffic between qubes. Both applications live outside this repository.
The examples here exercise the Xen interfaces directly.

## What works

- Direct boot, Xen console output, event channels, paravirtual clocks and timers,
  and guest shutdown.
- Typed Hermit/Linux IPC over shared memory. A service can hold independent
  endpoints for several authorized peers. Each direction of a channel queues
  eight messages with up to 224 bytes per message.
- Raw block I/O to one Xen virtual disk and raw Ethernet through Xen network
  frontends and backends. The lab exercises frontend reconnection in the same
  Hermit guest and a Hermit backend serving two Linux guests simultaneously.
- A shared XenStore client for device negotiation. The development revision
  also provides a native vchan client and handles toolstack poweroff requests.

## Try it under Xen

The commands below select the public networking revision, `b83605b8`, and its
matching forks. It includes IPC, block I/O, XenStore and Ethernet. At parent
revision `3e7fa593`, GitHub could not serve the pinned Hermit kernel
(`f894ab1b`) or rust-vmm Xen libraries (`41386d79`) on 2026-11-28.

Running the lab requires x86_64 Linux, Nix 2.27 or newer with flakes enabled,
access to `/dev/kvm`, and nested VMX or SVM. QEMU allocates 6 GiB to the outer VM.

```sh
git clone https://github.com/airlockos-org/hermit-xen.git
cd hermit-xen
git switch --detach b83605b8585c616d0e44f069463388b48dd2f2eb
git submodule update --init --recursive
nix develop
cargo run -- doctor
cargo run -- test --guest ipc       # Exchange messages between Hermit and Linux
cargo run -- test --guest netfront  # Exchange Ethernet frames with Linux
```

The lab boots Xen 4.20.4 and NixOS dom0 under QEMU/KVM. Each test creates a
disposable guest. `cargo run -- logs` shows the latest run summary. See
[testing and diagnostics](docs/testing.md) for block, multi-client networking,
and failure scenarios.

## Use from another project

`crates/xen-transport` is `no_std` by default, with optional `hermit` and `linux`
adapters. Pin the transport and the Nix builder to the same revision. For the
public networking revision, add this dependency to your Cargo manifest.

```toml
[dependencies]
xen-transport = { git = "https://github.com/airlockos-org/hermit-xen", rev = "b83605b8585c616d0e44f069463388b48dd2f2eb", features = ["hermit"] }
```

The flake exports `lib.x86_64-linux.buildHermitApplication` for external application
sources. It links the matching forked kernel and selects the pinned toolchain.
See [Building applications](docs/building.md) for a flake example and the
[transport README](crates/xen-transport/README.md) for the Rust API.

## Scope

Validation covers single-vCPU x86_64 guests. The caller authorizes each peer
and supplies application policy. SMP, suspend/resume and live migration remain
outside the validated configuration.

Use the kernel, transport and toolchain together as specified by the
[compatibility contract](docs/building.md#compatibility). Detailed
[IPC architecture](docs/xen-ipc.md), [boot notes](docs/boot.md) and
[contributor workflow and provenance](docs/contributing.md) describe the implementation.

Original code: MIT OR Apache-2.0. See [third-party notices](THIRD_PARTY.md) for
upstream attribution and the separate licenses of laboratory dependencies.
