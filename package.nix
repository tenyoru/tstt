{
  lib,
  rustPlatform,
  makeWrapper,
  installShellFiles,
  pkg-config,
  alsa-lib,
  ffmpeg,
  wtype,
  xdotool,
}:

let
  manifest = (lib.importTOML ./Cargo.toml).package;
in
rustPlatform.buildRustPackage {
  pname = manifest.name;
  inherit (manifest) version;

  src = lib.fileset.toSource {
    root = ./.;
    fileset = lib.fileset.unions [
      ./Cargo.toml
      ./Cargo.lock
      ./src
    ];
  };
  cargoLock.lockFile = ./Cargo.lock;

  nativeBuildInputs = [
    makeWrapper
    installShellFiles
    pkg-config
  ];
  # cpal reaches ALSA through the system's library.
  buildInputs = [ alsa-lib ];
  # The dictation tests record and encode a generated sound.
  nativeCheckInputs = [ ffmpeg ];

  # A key binding runs tstt outside any shell, so it brings the programs dictation runs.
  postInstall = ''
    wrapProgram $out/bin/tstt --prefix PATH : ${
      lib.makeBinPath [
        ffmpeg
        wtype
        xdotool
      ]
    }

    # Each script asks the program of this very package what fits at the cursor. zsh loads
    # its file as the function _tstt, which has to complete as well as register.
    installShellCompletion --cmd tstt \
      --bash <(COMPLETE=bash $out/bin/tstt) \
      --fish <(COMPLETE=fish $out/bin/tstt) \
      --zsh <(COMPLETE=zsh $out/bin/tstt
        echo '[[ $funcstack[1] == _tstt ]] && _clap_dynamic_completer_tstt "$@"')
  '';

  meta.mainProgram = "tstt";
}
