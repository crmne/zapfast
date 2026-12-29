#!/bin/sh
# Tests packaging/rpm/copr-bridge.sh, the %post scriptlet of the last COPR
# build, as rpm runs it. It writes to /etc, so it runs only as root in a
# throwaway Fedora container:
#
#   docker run --rm -v "$PWD:/src:ro" fedora:44 sh /src/packaging/rpm/test-copr-bridge.sh
#
# It checks the bundled key's fingerprint, then runs the script against a
# fresh system, a system with the COPR enabled, one where the installer
# already ran, and one holding another key under the same name.
set -eu

bridge=$(cd -- "$(dirname -- "$0")" && pwd)/copr-bridge.sh
fingerprint=B0B95BF2B3E883399AD408210F7B5D50F63E25E8
repo=/etc/yum.repos.d/plenty.repo
key=/etc/pki/rpm-gpg/RPM-GPG-KEY-plenty
copr=/etc/yum.repos.d/_copr:copr.fedorainfracloud.org:paolino:zapfast.repo
old_copr=/etc/yum.repos.d/_copr_paolino-zapfast.repo

[ "$(id -u)" -eq 0 ] && { [ -e /run/.containerenv ] || [ -e /.dockerenv ]; } ||
  { echo "Run this as root in a throwaway container: it writes to /etc." >&2; exit 1; }
command -v gpg >/dev/null 2>&1 || dnf install -y -q gnupg2 >/dev/null

fail() { echo "FAIL: $*" >&2; exit 1; }
pass() { echo "ok: $*"; }
same() { [ "$(md5sum <"$1")" = "$(md5sum <"$2")" ]; }
reset() { rm -f "$repo" "$key" "$copr" "$old_copr"; }
copr_repo() {
  printf '[copr:copr.fedorainfracloud.org:paolino:zapfast]\nname=Copr repo for zapfast owned by paolino\nbaseurl=https://download.copr.fedorainfracloud.org/results/paolino/zapfast/fedora-$releasever-$basearch/\nenabled=1\ngpgcheck=1\n' >"$1"
}
bridge() { sh "$bridge" || fail "the scriptlet exited $?"; }

# The bundled key is Plenty's: one primary key with the pinned fingerprint.
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
sed -n "/^key_text='/,/END PGP PUBLIC KEY BLOCK/{s/^key_text='//;s/'\$//;p;}" "$bridge" >"$work/key"
mkdir -m 700 "$work/gnupg"
got=$(gpg --homedir "$work/gnupg" --batch --show-keys --with-colons "$work/key" 2>/dev/null |
  sed -n '/^pub:/{n;s/^fpr:\{9\}\([^:]*\):.*/\1/p;}')
[ "$got" = "$fingerprint" ] || fail "bundled key fingerprint is '${got}', expected $fingerprint"
pass "bundled key fingerprint $fingerprint"

# What the installer's dnf branch writes.
cat >"$work/repo" <<'EOF'
[plenty]
name=plenty
baseurl=https://pkgs.plenty.is/rpm
enabled=1
repo_gpgcheck=1
gpgcheck=0
gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-plenty
EOF

# A fresh system without the COPR: both files, as the installer writes them.
reset
bridge
same "$repo" "$work/repo" || fail "plenty.repo differs from the installer's"
same "$key" "$work/key" || fail "the key file differs from the bundled key"
[ "$(stat -c %a "$repo") $(stat -c %a "$key")" = "644 644" ] || fail "modes are not 0644"
[ ! -e "$copr" ] && [ ! -e "$old_copr" ] || fail "made a COPR file"
ls /etc/yum.repos.d /etc/pki/rpm-gpg | grep -q zapfast-new && fail "left a temporary file"
pass "fresh system gets the installer's plenty.repo and key"

# A COPR user: the COPR turned off in place, and a second run changes nothing.
reset
copr_repo "$copr"
copr_repo "$old_copr"
bridge
grep -q '^enabled=0$' "$copr" && ! grep -q '^enabled=1' "$copr" || fail "COPR still enabled"
grep -q '^enabled=0$' "$old_copr" || fail "older COPR file still enabled"
same "$repo" "$work/repo" || fail "plenty.repo differs from the installer's"
sums=$(md5sum "$repo" "$key" "$copr" "$old_copr")
bridge
[ "$(md5sum "$repo" "$key" "$copr" "$old_copr")" = "$sums" ] || fail "a second run changed files"
pass "COPR user: plenty added, COPR enabled=0, second run idempotent"

# The installer already ran (its file may differ, e.g. a newer repo file):
# left exactly as it was.
reset
copr_repo "$copr"
printf '[plenty]\nname=plenty\nbaseurl=https://pkgs.plenty.is/rpm\nenabled=1\nrepo_gpgcheck=1\ngpgcheck=0\ngpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-plenty\n# installer\n' >"$repo"
cp "$work/key" "$key"
touch -d 2026-01-01 "$repo" "$key"
before=$(stat -c '%i %Y %s' "$repo" "$key")
bridge
[ "$(stat -c '%i %Y %s' "$repo" "$key")" = "$before" ] || fail "rewrote the installer's files"
grep -q '^enabled=0$' "$copr" || fail "COPR still enabled"
pass "installer's plenty.repo and key untouched, COPR enabled=0"

# Another key under the same name: nothing added, the COPR stays on.
reset
copr_repo "$copr"
mkdir -p "${key%/*}"
echo other >"$key"
bridge
[ "$(cat "$key")" = other ] || fail "replaced another key"
[ ! -e "$repo" ] || fail "added plenty.repo against another key"
grep -q '^enabled=1$' "$copr" || fail "turned the COPR off with no repository to replace it"
pass "another key under that name: nothing changed"

# A write that fails still lets the transaction finish, and adds nothing.
reset
copr_repo "$copr"
mkdir -p "$key.zapfast-new"
bridge
[ ! -e "$key" ] && [ ! -e "$repo" ] || fail "wrote files after a failed write"
grep -q '^enabled=1$' "$copr" || fail "turned the COPR off after a failed write"
rmdir "$key.zapfast-new"
pass "a failed write exits 0 and changes nothing"
reset
echo "all copr-bridge checks passed"
