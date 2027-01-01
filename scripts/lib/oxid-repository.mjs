// SPDX-License-Identifier: Apache-2.0

export const OXID_REPOSITORY = "betsudo/oxid";

export function canonicalOxidRepository(repository) {
  const slug = typeof repository === "string" ? repository.toLowerCase() : "";
  if (slug === OXID_REPOSITORY || slug === "medianoxlabs/oxid") return OXID_REPOSITORY;
  return null;
}
