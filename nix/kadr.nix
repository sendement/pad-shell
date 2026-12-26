{ lib, rustPlatform, fetchFromGitHub, fetchurl, pkg-config, patchelf, dbus, fontconfig, libgbm, libGL, libxkbcommon, wayland }:
let
  models = "https://huggingface.co/monkt/paddleocr-onnx/resolve/7b02d0a30a07ba2b92ad1ff5a8941ae2c633de65";
  model = path: sha256: fetchurl { url = "${models}/${path}"; inherit sha256; };
  ocr = {
    "det.onnx" = model "detection/v3/det.onnx" "ee40e80071ba3a320d4efda75f3e22047a7d049e9bf7bcaaf9daea23fc21b935";
    "rec-eslav.onnx" = model "languages/eslav/rec.onnx" "dc6bf0e855247decce214ba6dae5bc135fa0ad725a5918a7fcfb59fad6c9cdee";
    "dict-eslav.txt" = model "languages/eslav/dict.txt" "3e95f1581557162870cacdba5af91a4c6be2890710d395b0c3c7578e7ee5e6eb";
    "rec-english.onnx" = model "languages/english/rec.onnx" "4e16deb22c4da6468bdca539b2cd3c8687825538b67109177c47d359ab994cd7";
    "dict-english.txt" = model "languages/english/dict.txt" "e025a66d31f327ba0c232e03f407ae8d105e1e709e7ccb3f408aa778c24e70d6";
  };
in
rustPlatform.buildRustPackage (self: {
  pname = "kadr-screenshot";
  version = "0.3.0";
  src = fetchFromGitHub { owner = "sendement"; repo = "kadr"; tag = "v${self.version}"; hash = "sha256-BMQmGNPy3h2SmRl0hA6IYDvapg/NyZJEqYvGLx3t86k="; };
  cargoLock.lockFile = "${self.src}/Cargo.lock";
  nativeBuildInputs = [ pkg-config patchelf ];
  buildInputs = [ dbus fontconfig libgbm libGL libxkbcommon wayland ];
  doCheck = false;
  postPatch = ''
    substituteInPlace src/ocr/mod.rs --replace-fail /usr/share/kadr/models $out/share/kadr/models
  '';
  postInstall = ''
    # Beside kadr it would be taken as it is, without the rights it needs:
    # the module gives it those (security.wrappers).
    install -Dm755 $out/bin/kadr-kms -t $out/libexec; rm $out/bin/kadr-kms
    mkdir -p $out/share/kadr/models
    ${lib.concatStringsSep "\n" (lib.mapAttrsToList (n: f: "ln -s ${f} $out/share/kadr/models/${n}") ocr)}
    install -Dm644 data/kadr.desktop -t $out/share/applications
    install -Dm644 data/kadr.svg -t $out/share/icons/hicolor/scalable/apps
    install -Dm644 LICENSE THIRD_PARTY_NOTICES.md -t $out/share/licenses/kadr-screenshot
  '';
  postFixup = ''patchelf --add-rpath ${lib.makeLibraryPath [ libGL libgbm libxkbcommon wayland ]} $out/bin/kadr'';
  meta = { description = "Wayland screenshot tool with annotation layers"; homepage = "https://github.com/sendement/kadr"; license = lib.licenses.mit; platforms = [ "x86_64-linux" ]; mainProgram = "kadr"; };
})
