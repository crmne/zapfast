# ZapFast's last Fedora COPR build (paolino/zapfast) runs this as its %post
# scriptlet, so COPR users move to the signed repository at pkgs.plenty.is
# that https://zapfast.rocks/install adds. It writes the same two files the
# installer's dnf branch does, from the text below, never the network:
# /etc/yum.repos.d/plenty.repo, with repo_gpgcheck=1 and gpgkey pointing at
# the local key, and that key (fingerprint
# B0B95BF2B3E883399AD408210F7B5D50F63E25E8, checked by
# packaging/rpm/test-copr-bridge.sh). It never replaces either file, so an
# installer run stays as it was, and it adds the repository only when the
# key file is absent or holds this key. Then it turns the COPR repository
# off (enabled=0) and leaves its file in place.
#
# The package does not own these files: the pkgs.plenty.is build of zapfast
# doesn't either, and rpm would erase a file the outgoing package owned.
# Running it again changes nothing, and it never fails the transaction.

repo=/etc/yum.repos.d/plenty.repo
key=/etc/pki/rpm-gpg/RPM-GPG-KEY-plenty

key_text='-----BEGIN PGP PUBLIC KEY BLOCK-----

mDMEaxPqpBYJKwYBBAHaRw8BAQdAIJKw33tmxVVbLeLaulC2wPAehRMNZfLvSazY
xsletw20JFBsZW50eSBwYWNrYWdlcyA8cGFja2FnZXNAcGxlbnR5LmlzPoiQBBMW
CgA4FiEEsLlb8rPogzma1AghD3tdUPY+JegFAmsT6qQCGwMFCwkIBwIGFQoJCAsC
BBYCAwECHgECF4AACgkQD3tdUPY+JeiPzQD+KbBFvpQu/46sMsmUoxPV3lBPuhpI
waopGGnhRfY7U3sA/RYgTtRcVOM33aXvKtzgLcwWDdtY2fw1rdQHN/LuM3EI
=WdWt
-----END PGP PUBLIC KEY BLOCK-----'

repo_text='[plenty]
name=plenty
baseurl=https://pkgs.plenty.is/rpm
enabled=1
repo_gpgcheck=1
gpgcheck=0
gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-plenty'

# put writes text to a root-owned 0644 file through a temporary file
# beside it, so a file is either whole or absent.
put() {
  mkdir -p "${1%/*}" &&
    printf '%s\n' "$2" >"$1.zapfast-new" &&
    chmod 0644 "$1.zapfast-new" &&
    mv -f "$1.zapfast-new" "$1" || {
    rm -f "$1.zapfast-new"
    return 1
  }
  if command -v restorecon >/dev/null 2>&1; then restorecon "$1" >/dev/null 2>&1; fi
  return 0
}

zapfast_copr_bridge() {
  umask 022
  if [ -e "$key" ]; then
    # Another key under this name: adding the repository would fail every
    # update, so leave everything, the COPR included, as it is.
    [ "$(cat "$key" 2>/dev/null)" = "$key_text" ] || return 0
  else
    put "$key" "$key_text" || return 0
  fi
  if [ ! -e "$repo" ]; then
    put "$repo" "$repo_text" || return 0
  fi
  # dnf's copr plugin names the file after the hub, owner and project; dnf
  # before 4.2 used the short form.
  for copr in \
    "/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:paolino:zapfast.repo" \
    "/etc/yum.repos.d/_copr_paolino-zapfast.repo"; do
    if [ -f "$copr" ] && grep -q '^[[:space:]]*enabled[[:space:]]*=[[:space:]]*\(1\|[Tt]rue\|[Yy]es\)' "$copr"; then
      sed -i 's/^[[:space:]]*enabled[[:space:]]*=.*/enabled=0/' "$copr"
    fi
  done
  return 0
}

zapfast_copr_bridge || :
