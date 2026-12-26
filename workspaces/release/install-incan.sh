#!/usr/bin/env bash
set -euo pipefail

manifest_ref="${INCAN_TOOLCHAIN_MANIFEST:-}"
release="@release_tag@"
signer="@release_signer@"
release_base="https://github.com/@release_repository@/releases/download"
incan_home="${INCAN_HOME:-$HOME/.incan}"
bin_dir="${INCAN_BIN_DIR:-$HOME/.local/bin}"
toolchain_dir="${INCAN_INSTALL_TOOLCHAIN_DIR:-}"
target_override=""
archive_override=""
dry_run=false
command=""

usage() {
  cat <<'USAGE'
Install a qualified Incan 0.6 bundle using the pinned release bootstrap.

Usage: install-incan.sh [options]

  --manifest <URL|PATH>   Mirror of this release's pinned host manifest
  --target <TRIPLE>       Select a different qualified host for dry-run inspection
  --archive <PATH>        Verify and install a local copy of the named archive
  --incan-home <PATH>     Native installation home (default: $INCAN_HOME or ~/.incan)
  --bin-dir <PATH>        Expose commands here (default: $INCAN_BIN_DIR or ~/.local/bin)
  --dry-run               Verify and inspect the manifest without installing
  -h, --help              Show this help
USAGE
}

fail() {
  printf 'install-incan: %s\n' "$*" >&2
  exit 1
}

while [ "$#" -gt 0 ]; do
  option="${1%%=*}"
  case "$option" in
    --manifest|--target|--archive|--incan-home|--bin-dir)
      if [ "$option" = "$1" ]; then
        [ "$#" -ge 2 ] || fail "$1 requires a value"
        value="$2"
        shift
      else
        value="${1#*=}"
      fi
      [ -n "$value" ] || fail "$option requires a value"
      case "$option" in
        --manifest) manifest_ref="$value" ;;
        --target) target_override="$value" ;;
        --archive) archive_override="$value" ;;
        --incan-home) incan_home="$value" ;;
        --bin-dir) bin_dir="$value" ;;
      esac
      ;;
    --skip-rust) ;; # The native installer always checks its prerequisites.
    --package-install)
      [ "${INCAN_SKIP_NPM_INSTALL:-}" != 1 ] || exit 0
      ;;
    --dry-run) dry_run=true ;;
    -h|--help) usage; exit 0 ;;
    --run)
      [ "$#" -ge 2 ] || fail "--run requires a command"
      command="$2"
      case "$command" in
        incan|incan-lsp) ;;
        *) fail "unknown toolchain command: $command" ;;
      esac
      shift 2
      break
      ;;
    *) fail "unknown option: $1" ;;
  esac
  shift
done

detect_target() {
  local os arch
  os="$(uname -s)"
  arch="$(uname -m)"
  case "$os:$arch" in
    Darwin:arm64|Darwin:aarch64) printf '%s\n' aarch64-apple-darwin ;;
    Linux:x86_64|Linux:amd64) printf '%s\n' x86_64-unknown-linux-gnu ;;
    *) fail "no qualified Incan 0.6 bundle for $os $arch; on Windows, run powershell -NoProfile -ExecutionPolicy Bypass -File install.ps1, or install inside WSL" ;;
  esac
}

fetch() {
  case "$1" in
    https://*) curl --fail --location --silent --show-error --proto '=https' --proto-redir '=https' "$1" -o "$2" ;;
    file://*) cp -- "${1#file://}" "$2" ;;
    *) cp -- "$1" "$2" ;;
  esac
}

verify_checksum() {
  local digest
  if command -v shasum >/dev/null 2>&1; then
    digest="$(shasum -a 256 < "$1")"
  elif command -v sha256sum >/dev/null 2>&1; then
    digest="$(sha256sum < "$1")"
  else
    fail "shasum or sha256sum is required to verify $3"
  fi
  [ "${digest%% *}" = "$2" ] || fail "checksum mismatch for $3"
}

expose_commands() (
  local source name link old_target count=0 published=0 index
  local -a links=() sources=() previous=()
  for name in incan incan-lsp; do
    source="$incan_home/bin/$name"
    link="$bin_dir/$name"
    [ ! -e "$link" ] || [ -L "$link" ] || fail "refusing to replace non-symlink path: $link"
    old_target=""
    if [ -L "$link" ]; then old_target="$(readlink "$link")"; fi
    [ "$old_target" != "$source" ] || continue
    links+=("$link") sources+=("$source") previous+=("$old_target")
    count=$((count + 1))
  done
  restore_links() {
    for ((index=published-1; index>=0; index--)); do
      if [ -n "${previous[index]}" ]; then
        ln -sfn -- "${previous[index]}" "${links[index]}"
      else
        rm -f -- "${links[index]}"
      fi
    done
  }
  for ((index=0; index<count; index++)); do
    published=$((published + 1))
    if ! ln -sfn -- "${sources[index]}" "${links[index]}"; then
      restore_links
      exit 1
    fi
  done
)

release_pins() {
  local host pins
  # The release workflow fills these rows. The downloaded manifest supplies no executable data.
  while read -r host pins; do
    if [ "$host" = "$1" ]; then
      printf '%s\n' "$pins"
      return
    fi
  done <<'HOST_PINS'
@release_hosts@
HOST_PINS
  fail "no qualified Incan 0.6 bundle for $1"
}

provision() (
  [[ "$release" =~ ^v[0-9][A-Za-z0-9.+-]*$ ]] || fail "use the generated installer for a qualified release"
  local_target=""
  if [ "$dry_run" = false ] || [ -z "$target_override" ]; then
    local_target="$(detect_target)" || exit 1
  fi
  target="${target_override:-$local_target}"
  [ "$dry_run" = true ] || [ "$target" = "$local_target" ] || fail "cannot install a bundle for $target on $local_target"
  pins="$(release_pins "$target")" || exit 1
  read -r manifest_sha archive archive_sha incan incan_sha lsp lsp_sha <<< "$pins"
  ref="${manifest_ref:-$release_base/$release/package-$target.json}"
  case "$ref" in */*) base="${ref%/*}";; *) base=.;; esac

  stage="$(mktemp -d)"
  pending_lsp=""
  trap 'rm -rf -- "$stage"; if [ -n "$pending_lsp" ]; then rm -f -- "$pending_lsp"; fi' EXIT
  fetch "$ref" "$stage/manifest.json"
  verify_checksum "$stage/manifest.json" "$manifest_sha" "$ref"
  printf 'Incan %s (%s)\n  archive: %s\n  release signer: %s\n  incan home: %s\n  bin dir: %s\n' \
    "$release" "$target" "$archive" "$signer" "$incan_home" "$bin_dir"
  [ "$dry_run" = false ] || exit 0

  # Expose only commands whose external destinations are available before invoking the native installer.
  mkdir -p -- "$incan_home/bin" "$bin_dir"
  [ ! -L "$incan_home/bin" ] || fail "cannot install through a shared directory: $incan_home/bin"
  [ ! -d "$incan_home/bin/incan-lsp" ] || fail "refusing to replace directory: $incan_home/bin/incan-lsp"
  if [ ! "$bin_dir" -ef "$incan_home/bin" ]; then
    for name in incan incan-lsp; do
      link="$bin_dir/$name"
      [ ! -e "$link" ] || [ -L "$link" ] || fail "refusing to replace non-symlink path: $link"
    done
  fi

  fetch "$base/$incan" "$stage/incan"
  verify_checksum "$stage/incan" "$incan_sha" "$incan"
  fetch "${archive_override:-$base/$archive}" "$stage/$archive"
  verify_checksum "$stage/$archive" "$archive_sha" "$archive"
  fetch "$base/$archive.sigstore.json" "$stage/$archive.sigstore.json"
  fetch "$base/$lsp" "$stage/incan-lsp"
  verify_checksum "$stage/incan-lsp" "$lsp_sha" "$lsp"

  pending_lsp="$(mktemp "$incan_home/.incan-lsp.XXXXXX")"
  cp -- "$stage/incan-lsp" "$pending_lsp"
  chmod +x "$stage/incan" "$pending_lsp"
  "$stage/incan" toolchain install "$stage/$archive"
  mv -f -- "$pending_lsp" "$incan_home/bin/incan-lsp"
  pending_lsp=""

  if [ ! "$bin_dir" -ef "$incan_home/bin" ]; then
    expose_commands
  fi
)

# Resolve relative overrides before making links. The native process and commands share this same home.
case "$incan_home" in /*) ;; *) incan_home="$PWD/$incan_home" ;; esac
case "$bin_dir" in /*) ;; *) bin_dir="$PWD/$bin_dir" ;; esac
export INCAN_HOME="$incan_home"
if [ -z "$command" ]; then
  provision
  exit
fi
if [ -n "$toolchain_dir" ]; then
  executable="$toolchain_dir/bin/$command"
  [ -f "$executable" ] && [ -x "$executable" ] || fail "missing executable: $executable"
  exec "$executable" "$@"
fi
executable="$incan_home/bin/$command"
if [ ! -f "$executable" ] || [ ! -x "$executable" ]; then
  provision
  [ -f "$executable" ] && [ -x "$executable" ] || fail "installation did not provide executable: $executable"
fi
exec "$executable" "$@"
