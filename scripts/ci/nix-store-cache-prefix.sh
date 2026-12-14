#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
set -euo pipefail

# Cache restore merges SQLite databases. Limit fallback restores to the
# schema installed on this runner, even when the pinned installer downloads
# a newer Nix release.
schema="$(sudo -n sqlite3 -batch -noheader -readonly /nix/var/nix/db/db.sqlite <<'SQL'
  SELECT quote(type) || ' ' || quote(name) || ' ' || quote(sql)
  FROM sqlite_schema
  WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'
  ORDER BY type, name;
SQL
)"
if [[ "$schema" != *"'ValidPaths'"* ]]; then
  echo "The installed Nix store database has no ValidPaths table." >&2
  exit 1
fi

digest="$(printf '%s\n' "$schema" | sha256sum)"
printf 'prefix=nix8-build-%s-%s-\n' "${RUNNER_OS:?}" "${digest%% *}" >> "${GITHUB_OUTPUT:?}"
