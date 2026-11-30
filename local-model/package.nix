# llama.cpp as TorqOS runs it for the agents' local model (ADR-061; modules/local-model.nix): nixpkgs' own
# build and version, with one change. nixpkgs builds the CPU's code for the plainest x86_64 (no AVX at all, so
# that it runs anywhere), which leaves an AVX2 or AVX-512 machine at a fraction of its speed. Here every one of
# ggml's x86 variants is built, each a library of its own, and the fastest the processor has is chosen when the
# program starts (GGML_CPU_ALL_VARIANTS, which needs GGML_BACKEND_DL): the plainest is among them, so it still
# runs anywhere. The libraries are looked for in this package's own lib/ first (GGML_BACKEND_DIR), then beside the
# program and in its working directory (ggml's own search; the unit's working directory is /var/empty).
{ lib, stdenv, llama-cpp }:

llama-cpp.overrideAttrs (old: {
  pname = "torq-llama-cpp";
  cmakeFlags = old.cmakeFlags ++ lib.optionals stdenv.hostPlatform.isx86_64 [
    (lib.cmakeBool "GGML_BACKEND_DL" true)
    (lib.cmakeBool "GGML_CPU_ALL_VARIANTS" true)
    (lib.cmakeFeature "GGML_BACKEND_DIR" "${placeholder "out"}/lib")
  ];
  # It starts, and finds a CPU variant to run on, wherever it is built (the check host has no AVX2).
  doInstallCheck = true;
  installCheckPhase = ''
    runHook preInstallCheck
    $out/bin/llama-server --version
    ls $out/lib/libggml-cpu-x64.so $out/lib/libggml-cpu-haswell.so
    runHook postInstallCheck
  '';
})
