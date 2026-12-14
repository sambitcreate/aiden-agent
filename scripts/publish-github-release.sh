#!/usr/bin/env bash

set -euo pipefail

mode="all"
distribution_dir=""
while [[ "$#" -gt 0 ]]; do
  case "$1" in
    --prepare)
      if [[ "$mode" != "all" ]]; then
        echo "Specify at most one mode (--prepare or --publish)." >&2
        exit 1
      fi
      mode="prepare"
      shift
      ;;
    --publish)
      if [[ "$mode" != "all" ]]; then
        echo "Specify at most one mode (--prepare or --publish)." >&2
        exit 1
      fi
      mode="publish"
      shift
      ;;
    --*)
      echo "Unknown option: $1" >&2
      exit 1
      ;;
    *)
      if [[ -n "$distribution_dir" ]]; then
        echo "Unexpected positional argument: $1" >&2
        exit 1
      fi
      distribution_dir="$1"
      shift
      ;;
  esac
done
distribution_dir="${distribution_dir:-release/distribution}"
retry_attempts="${AIDEN_RELEASE_RETRY_ATTEMPTS:-4}"
retry_base_seconds="${AIDEN_RELEASE_RETRY_BASE_SECONDS:-2}"
repo_root="$(cd "$(dirname "$0")/.." && pwd)"
installer_source="$repo_root/install.sh"

if [[ ! "$retry_attempts" =~ ^[1-9][0-9]*$ ]]; then
  echo "Release retry attempts must be a positive integer." >&2
  exit 1
fi
if [[ ! "$retry_base_seconds" =~ ^[0-9]+$ ]]; then
  echo "Release retry delay must be a non-negative integer." >&2
  exit 1
fi

for required_name in GH_TOKEN GITHUB_REPOSITORY GITHUB_SHA RELEASE_TAG RELEASE_VERSION RUNNER_TEMP; do
  if [[ -z "${!required_name:-}" ]]; then
    echo "Missing required release environment: $required_name" >&2
    exit 1
  fi
done
if [[ "$RELEASE_TAG" != "v$RELEASE_VERSION" ]]; then
  echo "RELEASE_TAG ($RELEASE_TAG) must match v\$RELEASE_VERSION (v$RELEASE_VERSION)." >&2
  exit 1
fi

sleep_before_retry() {
  local attempt="$1"
  local delay=$((retry_base_seconds * attempt))
  if (( delay > 0 )); then
    sleep "$delay"
  fi
}

LOOKUP_OUTPUT=""

lookup_release() {
  local status
  set +e
  LOOKUP_OUTPUT="$(
    gh release view "$RELEASE_TAG" \
      --repo "$GITHUB_REPOSITORY" \
      --json tagName,targetCommitish,isDraft,assets \
      2>&1
  )"
  status=$?
  set -e

  if (( status == 0 )); then
    return 0
  fi
  if grep -Eq 'HTTP (404|[0-9.]+ 404)|404 Not Found|^release not found$' <<<"$LOOKUP_OUTPUT"; then
    return 1
  fi
  return 2
}

lookup_release_with_retry() {
  local attempt status
  for ((attempt = 1; attempt <= retry_attempts; attempt += 1)); do
    if lookup_release; then
      return 0
    else
      status=$?
    fi
    if (( status == 1 )); then
      return 1
    fi
    if (( attempt == retry_attempts )); then
      echo "GitHub release lookup did not settle after $retry_attempts attempts." >&2
      return 2
    fi
    sleep_before_retry "$attempt"
  done
}

release_matches_identity() {
  local expected_draft="$1"
  RELEASE_JSON="$LOOKUP_OUTPUT" node - "$GITHUB_SHA" "$expected_draft" <<'NODE'
const release = JSON.parse(process.env.RELEASE_JSON ?? "null");
const expectedSha = process.argv[2];
const expectedDraft = process.argv[3] === "true";
if (
  !release ||
  release.tagName !== process.env.RELEASE_TAG ||
  release.targetCommitish !== expectedSha ||
  release.isDraft !== expectedDraft
) {
  process.exit(1);
}
NODE
}

release_has_expected_assets() {
  RELEASE_JSON="$LOOKUP_OUTPUT" EXPECTED_ASSETS="$EXPECTED_ASSETS" node <<'NODE'
const release = JSON.parse(process.env.RELEASE_JSON ?? "null");
const expected = (process.env.EXPECTED_ASSETS ?? "").split("\n").filter(Boolean);
const assets = new Map(
  Array.isArray(release?.assets) ? release.assets.map((asset) => [asset.name, asset]) : [],
);
if (
  expected.length === 0 ||
  expected.some((name) => !assets.has(name) || !(assets.get(name)?.size > 0))
) {
  process.exit(1);
}
NODE
}

LATEST_LOOKUP_OUTPUT=""

lookup_latest_release() {
  local status
  set +e
  LATEST_LOOKUP_OUTPUT="$(
    gh release view \
      --repo "$GITHUB_REPOSITORY" \
      --json tagName \
      2>&1
  )"
  status=$?
  set -e

  if (( status == 0 )); then
    return 0
  fi
  if grep -Eq 'HTTP (404|[0-9.]+ 404)|404 Not Found|^release not found$' <<<"$LATEST_LOOKUP_OUTPUT"; then
    return 1
  fi
  return 2
}

lookup_latest_release_with_retry() {
  local attempt status
  for ((attempt = 1; attempt <= retry_attempts; attempt += 1)); do
    if lookup_latest_release; then
      return 0
    else
      status=$?
    fi
    if (( status == 1 )); then
      return 1
    fi
    if (( attempt == retry_attempts )); then
      echo "GitHub latest release lookup did not settle after $retry_attempts attempts." >&2
      return 2
    fi
    sleep_before_retry "$attempt"
  done
}

RELEASE_LIST_LOOKUP_OUTPUT=""

lookup_release_list() {
  local status
  set +e
  RELEASE_LIST_LOOKUP_OUTPUT="$(
    gh release list \
      --repo "$GITHUB_REPOSITORY" \
      --exclude-drafts \
      --limit 500 \
      --json tagName,isPrerelease \
      2>&1
  )"
  status=$?
  set -e

  if (( status == 0 )); then
    return 0
  fi
  if grep -Eq 'HTTP (404|[0-9.]+ 404)|404 Not Found|^release not found$' <<<"$RELEASE_LIST_LOOKUP_OUTPUT"; then
    return 1
  fi
  return 2
}

lookup_release_list_with_retry() {
  local attempt status
  for ((attempt = 1; attempt <= retry_attempts; attempt += 1)); do
    if lookup_release_list; then
      return 0
    else
      status=$?
    fi
    if (( status == 1 )); then
      return 1
    fi
    if (( attempt == retry_attempts )); then
      echo "GitHub release list lookup did not settle after $retry_attempts attempts." >&2
      return 2
    fi
    sleep_before_retry "$attempt"
  done
}

resolve_latest_flag() {
  local latest_lookup_status list_lookup_status
  local latest_json="" release_list_json=""
  if lookup_latest_release_with_retry; then
    latest_json="$LATEST_LOOKUP_OUTPUT"
  else
    latest_lookup_status=$?
    if (( latest_lookup_status != 1 )); then
      return 1
    fi
    if lookup_release_list_with_retry; then
      release_list_json="$RELEASE_LIST_LOOKUP_OUTPUT"
    else
      list_lookup_status=$?
      if (( list_lookup_status != 1 )); then
        return 1
      fi
      release_list_json="[]"
    fi
  fi
  LATEST_JSON="$latest_json" \
    RELEASE_LIST_JSON="$release_list_json" \
    RELEASE_TAG="$RELEASE_TAG" \
    RELEASE_VERSION="$RELEASE_VERSION" \
    node <<'NODE'
const parseSemver = (raw) => {
  if (typeof raw !== "string") return null;
  const normalized = raw.startsWith("v") ? raw.slice(1) : raw;
  const match =
    /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-((?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*))?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$/u.exec(
      normalized,
    );
  if (!match) return null;
  return {
    major: Number(match[1]),
    minor: Number(match[2]),
    patch: Number(match[3]),
    prerelease: match[4] ? match[4].split(".") : [],
  };
};
const compareSemver = (left, right) => {
  for (const key of ["major", "minor", "patch"]) {
    if (left[key] !== right[key]) return left[key] - right[key];
  }
  const leftPre = left.prerelease;
  const rightPre = right.prerelease;
  if (leftPre.length === 0 && rightPre.length === 0) return 0;
  if (leftPre.length === 0) return 1;
  if (rightPre.length === 0) return -1;
  const maxLength = Math.max(leftPre.length, rightPre.length);
  for (let index = 0; index < maxLength; index += 1) {
    if (index >= leftPre.length) return -1;
    if (index >= rightPre.length) return 1;
    const leftNumeric = /^(?:0|[1-9]\d*)$/u.test(leftPre[index]);
    const rightNumeric = /^(?:0|[1-9]\d*)$/u.test(rightPre[index]);
    if (leftNumeric && rightNumeric) {
      const diff = Number(leftPre[index]) - Number(rightPre[index]);
      if (diff !== 0) return diff;
    } else if (leftNumeric !== rightNumeric) {
      return leftNumeric ? -1 : 1;
    } else if (leftPre[index] !== rightPre[index]) {
      return leftPre[index] < rightPre[index] ? -1 : 1;
    }
  }
  return 0;
};
const candidateVersion = parseSemver(process.env.RELEASE_TAG);
if (!candidateVersion) {
  process.stderr.write(
    `Unable to compare release version '${process.env.RELEASE_VERSION}' (tag '${process.env.RELEASE_TAG ?? ""}').\n`,
  );
  process.exit(1);
}
if (candidateVersion.prerelease.length > 0) {
  process.stdout.write("--latest=false");
  process.exit(0);
}
const latest = process.env.LATEST_JSON ? JSON.parse(process.env.LATEST_JSON) : null;
let latestVersion = null;
if (latest !== null) {
  latestVersion = parseSemver(latest?.tagName);
  if (!latestVersion) {
    process.stderr.write(
      `Unable to compare release version '${process.env.RELEASE_VERSION}' against latest tag '${latest?.tagName ?? ""}'.\n`,
    );
    process.exit(1);
  }
} else {
  const releases = JSON.parse(process.env.RELEASE_LIST_JSON || "null");
  if (!Array.isArray(releases)) {
    process.stderr.write(
      `Unable to compare release version '${process.env.RELEASE_VERSION}' against published releases: invalid release list.\n`,
    );
    process.exit(1);
  }
  const stableReleases = releases.filter(
    (release) => release && release.isPrerelease !== true && release.isDraft !== true,
  );
  if (stableReleases.length === 0) {
    process.stdout.write("--latest");
    process.exit(0);
  }
  for (const release of stableReleases) {
    const parsed = parseSemver(release?.tagName);
    if (!parsed) {
      process.stderr.write(
        `Unable to compare release version '${process.env.RELEASE_VERSION}' against published tag '${release?.tagName ?? ""}'.\n`,
      );
      process.exit(1);
    }
    if (latestVersion === null || compareSemver(parsed, latestVersion) > 0) {
      latestVersion = parsed;
    }
  }
}
process.stdout.write(
  compareSemver(candidateVersion, latestVersion) >= 0 ? "--latest" : "--latest=false",
);
NODE
}

existing_owned_draft=false
if lookup_release_with_retry; then
  if release_matches_identity true; then
    existing_owned_draft=true
  else
    echo "Release or draft $RELEASE_TAG already exists; refusing to replace update assets." >&2
    exit 1
  fi
else
  lookup_status=$?
  if (( lookup_status != 1 )); then
    exit 1
  fi
fi

for update_arch in x64 arm64; do
  node "$(dirname "$0")/prepare-linux-update-feed.mjs" "$distribution_dir" "$update_arch" "$RELEASE_VERSION" --verify
done

if [[ "$mode" != "publish" ]]; then
  if [[ ! -f "$installer_source" || ! -x "$installer_source" ]]; then
    echo "Expected an executable checked-in install.sh before publishing." >&2
    exit 1
  fi
  install -m 0755 -- "$installer_source" "$distribution_dir/install.sh"
fi

cd "$distribution_dir"
shopt -s nullglob
dmg_assets=( *.dmg )
zip_assets=( *.zip )
appimage_assets=( *.AppImage )
deb_assets=( *.deb )
rpm_assets=( *.rpm )
if [[ "${#dmg_assets[@]}" -ne 1 || ! -f "${dmg_assets[0]}" ]]; then
  echo "Expected exactly one verified versioned DMG before publishing." >&2
  exit 1
fi
if [[ "${#zip_assets[@]}" -ne 1 || ! -f "${zip_assets[0]}" ]]; then
  echo "Expected exactly one verified versioned ZIP before publishing." >&2
  exit 1
fi
if [[ ! -f latest-mac.yml ]]; then
  echo "Expected verified latest-mac.yml before publishing." >&2
  exit 1
fi
for linux_kind in appimage deb rpm; do
  case "$linux_kind" in
    appimage)
      linux_assets=( "${appimage_assets[@]}" )
      linux_arches=( x86_64 arm64 )
      ;;
    deb)
      linux_assets=( "${deb_assets[@]}" )
      linux_arches=( amd64 arm64 )
      ;;
    rpm)
      linux_assets=( "${rpm_assets[@]}" )
      linux_arches=( x86_64 aarch64 )
      ;;
  esac
  if [[ "${#linux_assets[@]}" -ne 2 ]]; then
    echo "Expected exactly two verified Linux $linux_kind assets before publishing." >&2
    exit 1
  fi
  for linux_arch in "${linux_arches[@]}"; do
    matching=0
    for linux_asset in "${linux_assets[@]}"; do
      if [[ "$linux_asset" == *-"$linux_arch"-linux.* ]]; then
        matching=$((matching + 1))
      fi
    done
    if [[ "$matching" -ne 1 ]]; then
      echo "Expected one verified Linux $linux_kind asset for $linux_arch." >&2
      exit 1
    fi
  done
done

website_dmg="$RUNNER_TEMP/Aiden-Agent-Beta-arm64.dmg"
versioned_dmg_sha256="$(shasum -a 256 -- "${dmg_assets[0]}" | awk '{ print $1 }')"
if [[ "$mode" != "publish" ]]; then
  cp -- "${dmg_assets[0]}" "$website_dmg"
  website_sha256="$(shasum -a 256 -- "$website_dmg" | awk '{ print $1 }')"
  if [[ "$website_sha256" != "$versioned_dmg_sha256" ]]; then
    echo "Website DMG alias digest does not match versioned DMG ${dmg_assets[0]}." >&2
    exit 1
  fi
  shasum -a 256 -- \
    "${dmg_assets[@]}" \
    "${zip_assets[@]}" \
    "${appimage_assets[@]}" \
    "${deb_assets[@]}" \
    "${rpm_assets[@]}" \
    latest-mac.yml latest-linux.yml latest-linux-arm64.yml install.sh > SHA256SUMS
  printf '%s  %s\n' "$website_sha256" "$(basename "$website_dmg")" >> SHA256SUMS
fi

if [[ "$mode" == "prepare" ]]; then
  exit 0
fi

if [[ ! -f install.sh || ! -x install.sh ]]; then
  echo "Expected prepared executable install.sh before publishing; run --prepare first." >&2
  exit 1
fi
if [[ ! -f SHA256SUMS ]]; then
  echo "Expected prepared SHA256SUMS before publishing; run --prepare first." >&2
  exit 1
fi
if [[ ! -f "$website_dmg" ]]; then
  echo "Expected prepared website DMG alias before publishing; run --prepare first." >&2
  exit 1
fi
website_sha256="$(shasum -a 256 -- "$website_dmg" | awk '{ print $1 }')"
if [[ "$website_sha256" != "$versioned_dmg_sha256" ]]; then
  echo "Website DMG alias digest does not match versioned DMG ${dmg_assets[0]}." >&2
  exit 1
fi
if [[ "$(wc -l < SHA256SUMS | tr -d '[:space:]')" -ne 13 ]]; then
  echo "Expected SHA256SUMS to contain exactly 13 asset digests." >&2
  exit 1
fi
shasum -a 256 --check <(grep -v '  Aiden-Agent-Beta-arm64\.dmg$' SHA256SUMS) >/dev/null
recorded_website_sha256="$(
  awk '$2 == "Aiden-Agent-Beta-arm64.dmg" { count += 1; digest = $1 } END { if (count == 1) print digest }' SHA256SUMS
)"
if [[ "$recorded_website_sha256" != "$website_sha256" ]]; then
  echo "SHA256SUMS entry for Aiden-Agent-Beta-arm64.dmg does not match the prepared DMG." >&2
  exit 1
fi

release_assets=(
  "${dmg_assets[@]}"
  "${zip_assets[@]}"
  "${appimage_assets[@]}"
  "${deb_assets[@]}"
  "${rpm_assets[@]}"
  latest-mac.yml
  latest-linux.yml
  latest-linux-arm64.yml
  install.sh
  SHA256SUMS
  "$website_dmg"
)
expected_asset_names=(
  "${dmg_assets[@]}"
  "${zip_assets[@]}"
  "${appimage_assets[@]}"
  "${deb_assets[@]}"
  "${rpm_assets[@]}"
  latest-mac.yml
  latest-linux.yml
  latest-linux-arm64.yml
  install.sh
  SHA256SUMS
  "$(basename "$website_dmg")"
)
EXPECTED_ASSETS="$(printf '%s\n' "${expected_asset_names[@]}")"
export EXPECTED_ASSETS

# A reviewed docs/release-notes/<tag>.md sits between the Beta line and the generated changelog.
release_notes_dir="${AIDEN_RELEASE_NOTES_DIR:-$repo_root/docs/release-notes}"
release_notes_file="$release_notes_dir/$RELEASE_TAG.md"
release_notes="Aiden Agent beta release."
if [[ -f "$release_notes_file" ]]; then
  release_notes+=$'\n\n'"$(cat -- "$release_notes_file")"$'\n\n'
else
  release_notes+=" "
fi
release_notes+="Changes since the previous release:"

draft_ready=false
for ((attempt = 1; attempt <= retry_attempts; attempt += 1)); do
  if [[ "$existing_owned_draft" == true ]]; then
    if gh release upload "$RELEASE_TAG" \
      --repo "$GITHUB_REPOSITORY" \
      --clobber \
      -- "${release_assets[@]}"; then
      draft_ready=true
      break
    fi

    if lookup_release_with_retry; then
      if ! release_matches_identity true; then
        echo "Release creation collided with a release not owned by this workflow." >&2
        exit 1
      fi
    else
      lookup_status=$?
      if (( lookup_status != 1 )); then
        exit 1
      fi
      existing_owned_draft=false
    fi
  else
    if gh release create "$RELEASE_TAG" \
      --repo "$GITHUB_REPOSITORY" \
      --target "$GITHUB_SHA" \
      --title "Aiden Agent $RELEASE_VERSION" \
      --notes "$release_notes" \
      --generate-notes \
      --draft \
      -- "${release_assets[@]}"; then
      draft_ready=true
      break
    fi

    if lookup_release_with_retry; then
      if ! release_matches_identity true; then
        echo "Release creation collided with a release not owned by this workflow." >&2
        exit 1
      fi
      existing_owned_draft=true
      if gh release upload "$RELEASE_TAG" \
        --repo "$GITHUB_REPOSITORY" \
        --clobber \
        -- "${release_assets[@]}"; then
        draft_ready=true
        break
      fi
    else
      lookup_status=$?
      if (( lookup_status != 1 )); then
        exit 1
      fi
    fi
  fi

  if (( attempt == retry_attempts )); then
    echo "GitHub draft release could not be created after $retry_attempts attempts." >&2
    exit 1
  fi
  sleep_before_retry "$attempt"
done

if [[ "$draft_ready" != true ]] || ! lookup_release_with_retry; then
  echo "GitHub draft release could not be verified." >&2
  exit 1
fi
if ! release_matches_identity true || ! release_has_expected_assets; then
  echo "GitHub draft release identity or assets do not match the verified build." >&2
  exit 1
fi

latest_flag="$(resolve_latest_flag)"

published=false
for ((attempt = 1; attempt <= retry_attempts; attempt += 1)); do
  if gh release edit "$RELEASE_TAG" \
    --repo "$GITHUB_REPOSITORY" \
    --draft=false \
    "$latest_flag"; then
    published=true
    break
  fi

  if lookup_release_with_retry && release_matches_identity false; then
    published=true
    break
  fi

  if (( attempt == retry_attempts )); then
    echo "GitHub draft release could not be published after $retry_attempts attempts." >&2
    exit 1
  fi
  sleep_before_retry "$attempt"
done

if [[ "$published" != true ]] || ! lookup_release_with_retry; then
  echo "Published GitHub release could not be verified." >&2
  exit 1
fi
if ! release_matches_identity false || ! release_has_expected_assets; then
  echo "Published GitHub release identity or assets do not match the verified build." >&2
  exit 1
fi
