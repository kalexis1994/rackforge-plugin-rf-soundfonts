// A collection has one persistent grant. Individual libraries need distinct
// catalog and selection keys even when two maps have the same basename.
(() => {
  "use strict";

  async function expand(grant, request) {
    if (!/\.zip$/i.test(grant.display_name || "")) return [grant];
    const entries = await request("plugin.resource_entries", {
      grant_id: grant.grant_id,
      parent_id: "zip-banks",
    }).catch((error) => {
      throw new Error("Could not index ZIP. Use RackForge with ZIP bank support or select extracted banks. " + error.message);
    });
    const members = entries.filter((entry) =>
      entry.can_read && entry.kind === "file" && entry.id.startsWith("zip-bank-"));
    if (!members.length) throw new Error("No playable banks found in this ZIP. Check the file types and individual bank sizes.");
    return members.map((entry) => ({
      ...grant,
      grant_id: grant.grant_id + "/" + entry.id,
      archive_grant_id: grant.grant_id,
      entry_id: entry.id,
      display_name: entry.name,
    }));
  }

  async function libraries(grants, request) {
    const result = new Map();
    const errors = [];
    for (const grant of grants) {
      if (grant?.resource_id !== "user-soundfont" || grant?.kind !== "file" || !grant.grant_id) continue;
      try {
        for (const bank of await expand(grant, request)) result.set(bank.grant_id, bank);
      } catch (error) {
        errors.push(grant.display_name + " — " + error.message);
      }
    }
    return { banks: [...result.values()], errors };
  }

  function loadRequest(bank) {
    const name = bank.display_name || "";
    let bundle = null;
    if (!bank.archive_grant_id) {
      if (/\.nki$/i.test(name)) bundle = "nki_dependencies";
      if (/\.sfz$/i.test(name)) bundle = "sfz_dependencies";
    }
    return {
      target_resource_id: "user-soundfont",
      grant_id: bank.archive_grant_id || bank.grant_id,
      entry_id: bank.entry_id || null,
      bundle,
    };
  }

  window.rfBankCollections = { libraries, loadRequest };
})();
