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
    nativeBuildInputs = [ toolchain pkgs.removeReferencesTo ];
    # These musl binaries are static. Embedded standard-library source paths
    # must not pull the compiler closure into a small Linux client initrd.
    postFixup = ''
      remove-references-to -t ${toolchain} $out/bin/${bin}
    '';
    allowedReferences = [];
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
  netPeer = linuxPeer "linux-net-peer" "xen-net-peer" (transport ++ [ ../tests/guests/net_frames.rs ]);
  netControl = linuxPeer "linux-net-control" "xen-net-control" (transport ++ [ ../tests/guests/net_control.rs ]);
  netback = hermit.buildApplication {
    src = fixtureSource "hermit-netback" (transport ++ [ ../tests/guests/net_control.rs ]);
    manifestPath = "tests/guests/hermit-netback/Cargo.toml";
    bin = "hermit-xen-netback";
  };
  netHostile = hermit.buildApplication {
    src = fixtureSource "hermit-net-hostile" transport;
    manifestPath = "tests/guests/hermit-net-hostile/Cargo.toml";
    bin = "hermit-xen-net-hostile";
    kernelFeatures = [ "xen-net-selftest" ];
  };
  domainTool = pkgs.stdenv.mkDerivation {
    name = "xen-lab-domain-create";
    src = pkgs.lib.fileset.toSource {
      root = ../.;
      fileset = pkgs.lib.fileset.unions [ ../tests/guests/domain-create/Cargo.toml ../tests/guests/domain-create/Cargo.lock ../tests/guests/domain-create/build.rs ../tests/guests/domain-create/src ];
    };
    nativeBuildInputs = [ toolchain pkgs.rust-bindgen pkgs.rustPlatform.bindgenHook ];
    buildInputs = [ pkgs.xen ];
    LIBXL_HEADER = "${pkgs.lib.getDev pkgs.xen}/include/libxl.h";
    LIBXL_LIBDIR = "${pkgs.lib.getLib pkgs.xen}/lib";
    dontConfigure = true;
    buildPhase = ''
      ${hermit.setup}
      cargo build --locked --manifest-path tests/guests/domain-create/Cargo.toml --release
    '';
    installPhase = ''
      mkdir -p $out/bin
      cp "$CARGO_TARGET_DIR/release/xen-lab-domain-create" $out/bin/
    '';
  };

in { inherit smoke ipc block peer netfront netPeer netControl netback netHostile domainTool; }
