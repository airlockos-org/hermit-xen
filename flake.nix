{
  description = "Real Xen on nested KVM, with Linux and native Hermit PVH smoke tests";
  inputs.nixpkgs.url = "github:NixOS/nixpkgs/5dfba6236110080a54247d6460bc2ff5dda939cc";
  inputs.rust-overlay = { url = "github:oxalica/rust-overlay"; inputs.nixpkgs.follows = "nixpkgs"; };
  # Nix >= 2.27 includes checked-out submodules in the flake source.
  inputs.self.submodules = true;
  inputs.hermit-rs = { url = "github:hermit-os/hermit-rs/e9dc6784ad1a2dc6d18c6819ee51198cab9fb78a"; flake = false; };
  outputs = { self, nixpkgs, rust-overlay, ... }@inputs:
    let
      system = "x86_64-linux";
      pkgs = import nixpkgs { inherit system; };
      rustPkgs = import nixpkgs { inherit system; overlays = [ rust-overlay.overlays.default ]; };
      hermitToolchain = rustPkgs.rust-bin.nightly."2026-08-01".minimal.override {
        extensions = [ "rust-src" "llvm-tools" ];
        targets = [ "x86_64-unknown-none" "x86_64-unknown-linux-musl" ];
      };
      hermit = import ./nix/hermit.nix { inherit pkgs inputs; toolchain = hermitToolchain; };
      assets = import ./nix/lab.nix { inherit pkgs nixpkgs system fixtures; };
      fixtures = import ./nix/fixtures.nix { inherit pkgs hermit; toolchain = hermitToolchain; };
    in {
      lib.${system} = {
        # Consumers supply only their application-specific Linux services and
        # immutable artifacts; Xen/QEMU lifecycle remains in this lab.
        buildLab = { extraModules ? [] }: (import ./nix/lab.nix {
          inherit pkgs nixpkgs system fixtures extraModules;
        }).lab;
        buildHermitApplication = hermit.buildApplication;
        buildLinuxApplication = import ./nix/linux-application.nix {
          inherit pkgs;
          toolchain = hermitToolchain;
          inherit (hermit) setup deps;
        };
        dependencyLock = ./nix/hermit-deps.lock;
      };
      nixosConfigurations.dom0 = assets.dom0;
      packages.${system} = {
        default = assets.lab;
        lab = assets.lab;
        hello = hermit.buildApplication {
          src = pkgs.lib.fileset.toSource { root = ./examples/hello; fileset = pkgs.lib.fileset.unions [ ./examples/hello/Cargo.toml ./examples/hello/Cargo.lock ./examples/hello/src ]; };
          bin = "hello-hermit-xen";
        };
        hermit-smoke = fixtures.smoke;
        hermit-ipc = fixtures.ipc;
        hermit-block = fixtures.block;
        ipc-peer = fixtures.peer;
        hermit-netfront = fixtures.netfront;
        net-peer = fixtures.netPeer;
        net-control = fixtures.netControl;
        hermit-netback = fixtures.netback;
        hermit-net-hostile = fixtures.netHostile;
        domain-create = fixtures.domainTool;
        hermit-kernel = hermit.kernel;
        hermit-sources = pkgs.runCommand "hermit-xen-sources" {} ''
          cp -r ${hermit.sources} $out
        '';
        boot-iso = assets.iso;
        guest-initrd = assets.guest;
        controller = pkgs.rustPlatform.buildRustPackage {
          pname = "xen-lab";
          version = "0.1.0";
          src = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [ ./Cargo.toml ./Cargo.lock ./src ./crates/xen-transport ];
          };
          cargoLock.lockFile = ./Cargo.lock;
          cargoTestFlags = [ "--workspace" ];
          meta.mainProgram = "xen-lab";
        };
      };
      checks.${system} = {
        xen-ring = hermit.ringCheck;
        controller = self.packages.${system}.controller;
        external-application = self.packages.${system}.hello;
      };
      devShells.${system} = {
        default = pkgs.mkShell {
          packages = [ pkgs.cargo pkgs.rustc pkgs.rustfmt pkgs.clippy pkgs.qemu_kvm pkgs.binutils ];
        };
        hermit = pkgs.mkShell {
          packages = [ hermitToolchain rustPkgs.rust-bin.nightly."2026-08-01".rustfmt pkgs.pkg-config pkgs.openssl pkgs.binutils pkgs.gdb pkgs.qemu_kvm ];
        };
      };
    };
}
