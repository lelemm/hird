"use strict";
const $ = id => document.getElementById(id);
const words = { unpaired: "Not paired", connecting: "Connecting…", connected: "Connected to HIRD", error: "Not connected" };
async function render() {
  const { status, pairing, pending, instance } = await chrome.storage.local.get(["status", "pairing", "pending", "instance"]);
  const s = status || { state: pairing || pending ? "connecting" : "unpaired" };
  $("state").textContent = words[s.state] || s.state;
  $("detail").textContent = s.detail || "";
  $("pair").hidden = !!pairing;
  $("paired").hidden = !pairing;
  $("version").textContent = `Version ${chrome.runtime.getManifest().version_name || chrome.runtime.getManifest().version}` + (instance ? ` · ${instance.slice(0, 10)}` : "");
}
$("go").onclick = async () => {
  $("error").textContent = "";
  const r = await chrome.runtime.sendMessage({ pair: $("code").value });
  if (!r || !r.ok) $("error").textContent = (r && r.error) || "Could not pair.";
  else $("code").value = "";
  render();
};
$("forget").onclick = async () => { await chrome.runtime.sendMessage({ forget: true }); render(); };
chrome.storage.onChanged.addListener(render);
render();
