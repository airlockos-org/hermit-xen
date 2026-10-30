{ pkgs, hermit, toolchain }:
let
  transport = [ ../crates/xen-transport/Cargo.toml ../crates/xen-transport/src ];
  fixtureSource = name: extra: pkgs.lib.fileset.toSource {
    root = ../.;
    fileset = pkgs.lib.fileset.unions ([
      (../tests/guests + "/${name}/Cargo.toml")
      (../tests/guests + "/${name}/Cargo.lock")
      (../tests/guests + "/${name}/src")
    ] ++ extra);
  };
  smoke = hermit.buildApplication {
    src = fixtureSource "hermit-smoke" [];
    manifestPath = "tests/guests/hermit-smoke/Cargo.toml";
    bin = "hermit-xen-smoke";
  };
  ipc = hermit.buildApplication {
    src = fixtureSource "hermit-ipc" (transport ++ [ ../tests/guests/schema.rs ]);
    manifestPath = "tests/guests/hermit-ipc/Cargo.toml";
    bin = "hermit-xen-ipc";
  };
  block = hermit.buildApplication {
    src = fixtureSource "hermit-block" transport;
    manifestPath = "tests/guests/hermit-block/Cargo.toml";
    bin = "hermit-xen-block";
    kernelFeatures = [ "xen-store-selftest" ];
  };
  netfront = hermit.buildApplication {
    src = fixtureSource "hermit-netfront" (transport ++ [ ../tests/guests/net_frames.rs ]);
    manifestPath = "tests/guests/hermit-netfront/Cargo.toml";
    bin = "hermit-xen-netfront";
  };
  linuxPeer = name: bin: extra: pkgs.stdenv.mkDerivation {
    name = bin;
    src = fixtureSource name extra;
    nativeBuildInputs = [ toolchain ];
    dontConfigure = true;
    buildPhase = ''
      ${hermit.setup}
      export RUSTFLAGS='-Ctarget-feature=+crt-static -Clinker=rust-lld'
      cargo build --locked --manifest-path tests/guests/${name}/Cargo.toml --target x86_64-unknown-linux-musl --release
    '';
    installPhase = ''
      mkdir -p $out/bin
      cp "$CARGO_TARGET_DIR/x86_64-unknown-linux-musl/release/${bin}" $out/bin/
    '';
  };
  peer = linuxPeer "linux-peer" "xen-ipc-peer" (transport ++ [ ../tests/guests/schema.rs ]);
  netPeer = linuxPeer "linux-net-peer" "xen-net-peer" [ ../tests/guests/net_frames.rs ];

in { inherit smoke ipc block peer netfront netPeer; }
