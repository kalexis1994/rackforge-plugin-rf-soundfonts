const test = require("node:test");
const assert = require("node:assert/strict");
global.window = {};
require("../portable-plugin/package/web/bank-collections.js");
const { libraries, loadRequest } = window.rfBankCollections;
function file(id, name) {
  return { kind: "file", resource_id: "user-soundfont", grant_id: id, display_name: name };
}
test("ZIP members share their source grant and keep independent catalogs", async () => {
  const collection = file("opaque", "My Collection.ZIP");
  const request = async (method, params) => {
    assert.equal(method, "plugin.resource_entries");
    assert.deepEqual(params, { grant_id: "opaque", parent_id: "zip-banks" });
    return ["Pianos/Keys.nki", "Leads/Keys.nki"].map((name, index) => ({
      kind: "file", id: "zip-bank-" + index, name, can_read: true,
    }));
  };
  const { banks, errors } = await libraries([collection, collection], request);
  assert.deepEqual(errors, []);
  assert.equal(banks.length, 2);
  assert.notEqual(banks[0].grant_id, banks[1].grant_id);
  assert.deepEqual(loadRequest(banks[1]), {
    target_resource_id: "user-soundfont", grant_id: "opaque", entry_id: "zip-bank-1", bundle: null,
  });
});
test("one inaccessible ZIP leaves single-file grants usable", async () => {
  const { banks, errors } = await libraries([
    file("bad", "lost.zip"), file("one", "piano.SF2"), file("two", "pad.sfz"),
  ], async () => { throw new Error("missing archive"); });
  assert.equal(errors.length, 1);
  assert.equal(loadRequest(banks[0]).grant_id, "one");
  assert.equal(loadRequest(banks[1]).bundle, "sfz_dependencies");
});
