// Exercise the actual wasm-v1 ABI with private .rfbank fixtures.
const fs = require("node:fs");
const path = require("node:path");
const assert = require("node:assert/strict");
const [wasm, directory, factoryPath] = process.argv.slice(2);
const moduleBytes = new WebAssembly.Module(fs.readFileSync(wasm));
const factory = factoryPath ? fs.readFileSync(factoryPath) : null;
function play(file) {
  const api = new WebAssembly.Instance(moduleBytes).exports;
  const call = (name, ...args) => assert.equal(api["rackforge_" + name](...args), 0, file + " " + name);
  call("initialize");
  call("prepare", 48000, 128, 0, 2);
  const bank = fs.readFileSync(path.join(directory, file));
  const transfer = api.rackforge_transfer_ptr();
  const capacity = api.rackforge_capacity_transfer_bytes();
  const copy = (data) => new Uint8Array(api.memory.buffer, transfer, data.length).set(data);
  function deliver(resource, data) {
    const id = Buffer.from(resource);
    copy(id);
    call("resource_begin", id.length, BigInt(data.length));
    for (let offset = 0; offset < data.length; offset += capacity) {
      const block = data.subarray(offset, offset + capacity);
      copy(block);
      call("resource_write", BigInt(offset), block.length);
    }
    call("resource_end");
  }
  if (factory) deliver("factory-soundfont", factory);
  deliver("user-soundfont", bank);
  const size = api.rackforge_preset_catalog();
  assert.ok(size > 0);
  const presets = JSON.parse(Buffer.from(api.memory.buffer, transfer, size).toString()).presets;
  assert.ok(presets.length);
  const preset = Buffer.from(presets[0].id);
  copy(preset);
  call("load_preset", preset.length);
  new Uint8Array(api.memory.buffer, api.rackforge_midi_ptr(), 8).set([0, 0, 0, 0, 144, 60, 100, 3]);
  let peak = 0;
  for (let i = 0; i < 96; i++) {
    call("process", 128, 0, 2, i === 0 ? 1 : 0, 0);
    const output = new Float32Array(api.memory.buffer, api.rackforge_output_ptr(), 256);
    for (const sample of output) peak = Math.max(peak, Math.abs(sample));
  }
  assert.ok(Number.isFinite(peak) && peak > 0, file);
  const memory = api.memory.buffer.byteLength / 1048576;
  assert.ok(memory <= 512, file + " exceeds wasm-v1 budget");
  console.log(file, peak.toFixed(4), memory.toFixed(2) + " MiB");
  return memory;
}
const banks = fs.readdirSync(directory).filter((file) => /\.rfbank$/i.test(file));
assert.ok(banks.length);
console.log(banks.length, "banks, maximum MiB", Math.max(...banks.map(play)));
