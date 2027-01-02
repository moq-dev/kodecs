{
  description = "kodecs - reusable media crates";

  # Opt into moq-dev/moq's binary cache with --accept-flake-config.
  # `fallback` allows local builds if a cached path expires.
  # nix.kixel.quest serves the toolchains the quest input pins, and quest.toml
  # requires it (`quest check`).
  nixConfig = {
    extra-substituters = [
      "https://nix.moq.dev"
      "https://nix.kixel.quest"
    ];
    extra-trusted-public-keys = [
      "nix.moq.dev-1:BZ0DtCypDFv1ESX3hxuB42yc0vitSA1YHojSmVwB5bk="
      "nix.kixel.quest-2:VxG5pPqlpBKsAoH+pudaBvTehL5DRBbkMtblKZnK8qY="
    ];
    fallback = true;
  };

  inputs = {
    # quest's nixpkgs, so every repository's dev shell gets the same C compiler and mbx
    # shares build scripts, proc-macros, and the crates built on them across repositories.
    nixpkgs.follows = "quest/nixpkgs";
    flake-utils.url = "github:numtide/flake-utils";
    rust-overlay.follows = "quest/rust-overlay";
    quest = {
      url = "github:kixel-ai/quest";
      inputs.flake-utils.follows = "flake-utils";
    };
    # The CLI's release. It runs any harness speaking its wire protocol, so the bench crates take
    # a caret requirement and only a release that raises the protocol must move with them.
    swole = {
      url = "github:kixel-ai/swole/cargo-swole-v0.6.1";
    };
    # NixOS 24.05 for its libpipewire 1.0, the oldest still in long-term distributions such as
    # Ubuntu 24.04. Only the .#pipewire-1_0 shell fetches it.
    nixpkgs-24_05.url = "github:NixOS/nixpkgs/nixos-24.05";
  };

  outputs =
    {
      nixpkgs,
      flake-utils,
      rust-overlay,
      quest,
      swole,
      nixpkgs-24_05,
      ...
    }:
    flake-utils.lib.eachDefaultSystem (
      system:
      let
        pkgs = import nixpkgs {
          inherit system;
          overlays = [ (import rust-overlay) ];
        };

        rust-toolchain = (pkgs.rust-bin.fromRustupToolchainFile ./rust-toolchain.toml).override {
          # What `just clippy` cross-checks. Each needs only its std: a check links nothing.
          targets = [
            "x86_64-pc-windows-gnu"
            "wasm32-unknown-unknown"
            "aarch64-linux-android"
            "aarch64-apple-darwin"
          ];
        };
        quest-cli = quest.packages.${system}.default;
        swole-cli = swole.packages.${system}.default;

        # The standalone release has no Intel Mac binary.
        upstream = (builtins.fromTOML (builtins.readFile ./snek.toml)).upstream.snek;
        tags = builtins.attrNames upstream.pins;
        tag = assert builtins.length tags == 1; builtins.head tags;
        snek =
          let
            hashes = builtins.fromJSON (builtins.readFile ./nix/${tag}.json);
          in
          if builtins.hasAttr system hashes then
            let
              archive = pkgs.fetchurl {
                url = "${upstream.url}/releases/download/${tag}/snek-${system}.tar.gz";
                name = "${tag}-${system}.tar.gz";
                sha256 = hashes.${system};
              };
            in
            pkgs.runCommand tag { } ''
              mkdir -p "$out/bin"
              tar -xzf ${archive} -C "$out/bin" snek
            ''
          else
            null;
        # snek uses curl to download and verify the pinned MIR over HTTPS.
        snek-tools =
          [ pkgs.curl pkgs.python3 ]
          ++ pkgs.lib.optional (snek != null) snek;

        # OpenH264, which kodecs-h264-reference loads as a reference decoder, built so the bench
        # holds kodecs-h264 to its SIMD kernels (NASM and AVX2 on x86, NEON on aarch64), at the
        # release kodecs-h264-reference/src/openh264/sys.rs binds. nixpkgs-unstable has 2.6.0, which
        # fails four more conformance streams (2.7.0 is in NixOS/nixpkgs#589315, in staging).
        openh264 = pkgs.openh264.overrideAttrs {
          version = "2.7.0";
          src = pkgs.fetchFromGitHub {
            owner = "cisco";
            repo = "openh264";
            tag = "v2.7.0";
            hash = "sha256-Elcd//UfC928mFXBwYN3L/+XegZ5aXoa/he/2Qw7YaQ=";
          };
          # 2.7.0 includes the one patch nixpkgs carries for 2.6.0.
          patches = [ ];
          # Upstream's meson build defines X86_ASM for C alone, so its C++, the whole decoder,
          # links the x86 kernels but never calls them (its Makefile defines it for both).
          postPatch = ''
            substituteInPlace meson.build \
              --replace-fail "'-DX86_ASM', language: 'c')" "'-DX86_ASM', language: ['c', 'cpp'])" \
              --replace-fail "'-DX86_32_ASM', language: 'c')" "'-DX86_32_ASM', language: ['c', 'cpp'])"
          '';
          # nixpkgs builds meson projects as `plain`, without upstream's optimization flags.
          mesonBuildType = "release";
        };

        # Tests load these absolute paths: the shell sets no LD_LIBRARY_PATH and
        # NixOS runners have no /usr/lib for a soname lookup.
        ffi-env = pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
          KODECS_LIBASOUND = "${pkgs.lib.getLib pkgs.alsa-lib}/lib/libasound.so.2";
          KODECS_LIBPIPEWIRE = "${pkgs.lib.getLib pkgs.pipewire}/lib/libpipewire-0.3.so.0";
        };

        # Put the mbx Cargo shim back ahead of the shell's pinned toolchain when installed.
        cargo-shim = ''
          status=$(mbx setup --status 2>/dev/null || true)
          shim=$(printf '%s\n' "$status" | sed -n '1s/.*: //p')
          if [ -x "$shim" ]; then
            export PATH="$(dirname "$shim"):$PATH"
          fi
        '';

        dev-shell =
          extraPackages:
          pkgs.mkShell {
            packages = [
              rust-toolchain
              pkgs.git
              pkgs.just
              pkgs.cargo-shear
              pkgs.cargo-sort
              # The executed wasm parity harnesses use Node's WebAssembly runtime.
              pkgs.nodejs-slim
              # `just test` reads cargo's JSON messages to find the kodecs-h264 rlib it checks.
              pkgs.jq
            ]
            # kodecs-pipewire's tests start a private `pipewire` daemon.
            ++ pkgs.lib.optional pkgs.stdenv.hostPlatform.isLinux pkgs.pipewire
            ++ snek-tools
            ++ extraPackages;

            env = ffi-env // {
              # Otherwise every C link's RUNPATH names this checkout, so a test that runs or loads
              # one never replays from swole's cache in another.
              NIX_NO_SELF_RPATH = "1";
            };

            shellHook = cargo-shim + ''

              # Names the checkout this shell was entered for, so `quest test` runs quest.toml's
              # tasks here instead of entering the shell again; quest checks the shells match first.
              QUEST_DEV_SHELL=$PWD
              while [ ! -f "$QUEST_DEV_SHELL/flake.nix" ] && [ "$QUEST_DEV_SHELL" != / ]; do
                QUEST_DEV_SHELL=$(dirname "$QUEST_DEV_SHELL")
              done
              if [ -f "$QUEST_DEV_SHELL/flake.nix" ]; then
                export QUEST_DEV_SHELL
              else
                unset QUEST_DEV_SHELL
              fi
            '';
          };

        # The FFmpeg, x264, and libvmaf kodecs-h264-reference's build script binds, all from
        # cache.nixos.org, so `just check` can compile the crate without building OpenH264.
        reference-build-shell =
          extraPackages:
          dev-shell (
            [
              # libavcodec, x264, and libvmaf, bound with bindgen, which needs libclang.
              pkgs.ffmpeg-headless
              pkgs.x264
              pkgs.libvmaf
              pkgs.pkg-config
              pkgs.rustPlatform.bindgenHook
            ]
            ++ extraPackages
          );

        # Only jobs that run kodecs-h264-reference need OpenH264 at runtime.
        # Keep it out of the compile-only shell even when the Linux cache has it.
        reference-shell =
          extraPackages:
          (reference-build-shell extraPackages).overrideAttrs (old: {
            env = old.env // {
              # kodecs-h264-reference's tests, fuzz target, and benches load OpenH264 from here,
              # and fail without it.
              KODECS_OPENH264 = "${openh264}/lib/libopenh264${pkgs.stdenv.hostPlatform.extensions.sharedLibrary}";
            };
          });
      in
      {
        # The quest CLI alone, to validate the tree without the full shell.
        packages.quest = quest-cli;

        # Keep the toolchain cargo-fuzz needs for sanitizers out of the stable shell.
        devShells.fuzz = pkgs.mkShell {
          packages = [
            pkgs.rust-bin.nightly."2026-11-22".minimal
            pkgs.cargo-fuzz
            # Provide llvm-symbolizer so libFuzzer/ASan avoid macOS `atos` stalls
            # and keep crash and coverage output symbolized.
            pkgs.llvm
          ] ++ snek-tools;
          env = pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isDarwin {
            ASAN_SYMBOLIZER_PATH = "${pkgs.llvm}/bin/llvm-symbolizer";
            LLVM_SYMBOLIZER_PATH = "${pkgs.llvm}/bin/llvm-symbolizer";
          };
          shellHook = cargo-shim;
        };

        # `just miri` and `just sanitize`, on the fuzz shell's nightly so the three share one
        # toolchain. Miri builds its own sysroot from rust-src, as -Zbuild-std does to instrument std.
        # The live tests load the dev shell's libraries and start its PipeWire daemon.
        devShells.nightly = pkgs.mkShell {
          packages = [
            # quest.toml's Miri tasks run `just miri` in this shell.
            pkgs.just
            (pkgs.rust-bin.nightly."2026-11-22".minimal.override {
              extensions = [
                "miri"
                "rust-src"
              ];
            })
          ]
          ++ snek-tools
          ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
            pkgs.pipewire
            pkgs.util-linux # flock for the shared Miri sysroot
            # The llvm-symbolizer sanitizer reports name their frames with.
            pkgs.llvm
          ];
          env = ffi-env;
          shellHook = cargo-shim;
        };

        # `just pipewire-1_0`: the dev shell, with kodecs-pipewire's tests loading libpipewire 1.0.
        devShells.pipewire-1_0 = (dev-shell [ ]).overrideAttrs (old: {
          env = old.env // {
            KODECS_LIBPIPEWIRE = "${
              pkgs.lib.getLib nixpkgs-24_05.legacyPackages.${system}.pipewire
            }/lib/libpipewire-0.3.so.0";
          };
        });

        # `just vaapi`'s libva, VA-API drivers, and FFmpeg, from nixpkgs because a
        # distro's may leave H.264 and H.265 out (Fedora's Mesa and FFmpeg do), and
        # the shell's loader cannot dlopen a non-NixOS host's libva anyway.
        devShells.vaapi =
          if pkgs.stdenv.hostPlatform.isLinux then
            (dev-shell [
              pkgs.ffmpeg-full
              pkgs.libva-utils
            ]).overrideAttrs (old: {
              env = old.env // {
                # kodecs-vaapi dlopens libva by soname, as it does on a user's machine.
                LD_LIBRARY_PATH = "${pkgs.lib.getLib pkgs.libva}/lib";
                LIBVA_DRIVERS_PATH = pkgs.lib.concatMapStringsSep ":" (driver: "${driver}/lib/dri") (
                  # iHD for Broadwell and later, i965 for older Intel.
                  [ pkgs.mesa ]
                  ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isx86_64 [
                    pkgs.intel-media-driver
                    pkgs.intel-vaapi-driver
                  ]
                );
              };
            })
          else
            pkgs.mkShell {
              shellHook = ''
                echo "the .#vaapi shell needs Linux: VA-API is Linux-only" >&2
                exit 1
              '';
            };

        # `just vkvideo`'s Vulkan loader, Mesa drivers, and FFmpeg, for the same reasons.
        devShells.vkvideo =
          if pkgs.stdenv.hostPlatform.isLinux then
            (dev-shell [
              pkgs.ffmpeg-full
              pkgs.vulkan-tools
            ]).overrideAttrs (old: {
              env = old.env // {
                # kodecs-vkvideo dlopens the loader by soname, as it does on a user's machine.
                LD_LIBRARY_PATH = "${pkgs.lib.getLib pkgs.vulkan-loader}/lib";
                VK_DRIVER_FILES = "${pkgs.mesa}/share/vulkan/icd.d";
                # What the shader and barriers get wrong, a driver may forgive.
                VK_LAYER_PATH = "${pkgs.vulkan-validation-layers}/share/vulkan/explicit_layer.d";
              };
            })
          else
            pkgs.mkShell {
              shellHook = ''
                echo "the .#vkvideo shell needs Linux: its drivers are Mesa's" >&2
                exit 1
              '';
            };

        # kodecs-h264-harness/clips/'s x264, FFmpeg with every hardware encoder its platform has,
        # and on Linux the virtual display the screen captures are recorded on. Pinned, so the x264
        # clips re-encode byte for byte.
        devShells.clips = pkgs.mkShell {
          packages = [
            pkgs.ffmpeg-full
            pkgs.x264
          ]
          ++ pkgs.lib.optionals pkgs.stdenv.hostPlatform.isLinux [
            pkgs.xorg-server
            pkgs.xterm
            pkgs.xdotool
            pkgs.feh
            pkgs.vim
          ];
          env = pkgs.lib.optionalAttrs pkgs.stdenv.hostPlatform.isLinux {
            FONTCONFIG_FILE = pkgs.makeFontsConf { fontDirectories = [ pkgs.dejavu_fonts ]; };
          };
        };

        # `just release` (release.yml) and `just semver` (Nightly and local checks), keeping
        # mkShell's C toolchain (`cc`) for rustc linking while omitting `swole` and dev-only tools
        # so every main push avoids building `swole`. The jq and mbx hook support semver's metadata
        # and shared Cargo cache, while release.yml does not install mbx and leaves the hook inert.
        # release-plz silently skips its API compatibility check without cargo-semver-checks.
        devShells.release = pkgs.mkShell {
          packages = [
            rust-toolchain
            pkgs.git
            pkgs.just
            pkgs.jq
            pkgs.release-plz
            pkgs.cargo-semver-checks
          ]
          ++ snek-tools
          # Archive verification starts a private daemon for kodecs-pipewire.
          ++ pkgs.lib.optional pkgs.stdenv.hostPlatform.isLinux pkgs.pipewire;
          # The offline kodecs-alsa archive tests load libasound and its PipeWire plugin.
          env = ffi-env;
          shellHook = cargo-shim;
        };

        # Browser demos only. dev-shell supplies rust-toolchain and snek-tools.
        devShells.demo = dev-shell [
          pkgs.wasm-bindgen-cli
          pkgs.binaryen
          pkgs.brotli
          pkgs.bun
          pkgs.chromium
        ];

        # Hosted jobs that only fetch inputs or enter a recipe's own shell.
        devShells.just = pkgs.mkShellNoCC {
          packages = [
            pkgs.just
            pkgs.curl
          ];
        };
        # Jobs that run Cargo directly need the toolchain and mbx hook, but no benchmark runner.
        devShells.ci = dev-shell [ ];
        # `just test` runs tests with `swole test`, and `just bench` times benches with `swole bench`.
        devShells.default = dev-shell [ swole-cli ];
        # `just interop`'s live peers: FFmpeg for RTMP and SRT, and libsrt's srt-live-transmit.
        # ffmpeg-headless is the build kodecs-h264-reference binds, so it comes from cache.nixos.org.
        devShells.interop = dev-shell [
          pkgs.ffmpeg-headless
          pkgs.srt
        ];
        # `just check`'s compile-only shell for kodecs-h264-reference, without OpenH264.
        devShells.reference-build = reference-build-shell [ ];
        devShells.reference = reference-shell [ ];
        # Nightly may omit unchanged external C references from paired runs, but this shell still
        # builds and lists every member, including kodecs-h264-reference's OpenH264 and FFmpeg.
        devShells.bench = reference-shell [ swole-cli pkgs.binaryen pkgs.brotli ];
      }
    );
}
