# libfprint with the secure channel (SDCP) the reader of the ROG Xbox Ally X
# wants (see packaging/fprint/build.sh).
{ libfprint, fetchFromGitLab, openssl }:
libfprint.overrideAttrs (old: {
  version = "sdcp-2d7c527";
  src = fetchFromGitLab {
    domain = "gitlab.freedesktop.org";
    owner = "libfprint";
    repo = "libfprint";
    rev = "2d7c527";
    hash = "sha256-sCUp5u2mZJts/5jE75e1uAYAHJWtf6fZoZu4yGW8/R0=";
  };
  patches = [ ../packaging/fprint/sdcp-keys.patch ];
  buildInputs = old.buildInputs ++ [ openssl ];
})
