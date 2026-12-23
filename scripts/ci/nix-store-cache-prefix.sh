#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
set -euo pipefail

# cache-nix-action v7.0.2 copies ValidPaths with SELECT * into a fixed
# nine-column table. A matching cache key alone cannot make that merge safe.
store_info="$(sudo -n sqlite3 -batch -noheader -readonly /nix/var/nix/db/db.sqlite <<'SQL'
  SELECT group_concat(name, '|')
  FROM (SELECT name FROM pragma_table_xinfo('ValidPaths') WHERE hidden != 1 ORDER BY cid);

  SELECT quote(type) || ' ' || quote(name) || ' ' || quote(sql)
  FROM sqlite_schema
  WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'
  ORDER BY type, name;
SQL
)"
columns="${store_info%%$'\n'*}"
if [[ "$columns" != 'id|path|hash|registrationTime|deriver|narSize|ultimate|sigs|ca' ]]; then
  echo "Skipping the Nix store archive: ValidPaths is incompatible with the pinned cache merger."
  printf 'compatible=false\n' >> "${GITHUB_OUTPUT:?}"
  exit 0
fi

schema="${store_info#*$'\n'}"
digest="$(printf '%s\n' "$schema" | sha256sum)"
printf 'compatible=true\nprefix=nix8-build-%s-%s-\n' "${RUNNER_OS:?}" "${digest%% *}" >> "${GITHUB_OUTPUT:?}"
