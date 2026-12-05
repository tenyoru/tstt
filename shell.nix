{
  pkgs ? import <nixpkgs> { },
}:

pkgs.mkShell {
  packages = with pkgs; [
    rustc
    cargo
    clippy
    rustfmt
    rust-analyzer
    cargo-deny
    just
    nixfmt
    # The dictation tests run it; the user's own is used otherwise.
    ffmpeg
    # cpal reaches ALSA through the system's library.
    pkg-config
    alsa-lib
  ];

  # nixpkgs' rustc ships without the standard library's source, which rust-analyzer needs.
  RUST_SRC_PATH = "${pkgs.rustPlatform.rustLibSrc}";
}
