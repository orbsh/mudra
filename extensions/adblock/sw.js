// mudra-adblock: the static ruleset in rules.json is the base (it works with
// mudrad stopped). This worker only adds the rules mudra hands out, so a user
// can block more without repacking the extension.
//
// Why dynamic rules and not a second static file: static rulesets are part of
// the package and immutable at runtime — Chrome reads them at install and only
// a reload of the extension picks up a new file. Dynamic rules live in the
// extension but can be replaced at any time, which is what "managed from
// outside" needs.
//
// The daemon is not a dependency: if 8899 is down this fails quietly and the
// static ruleset keeps doing the work.

const API = "http://127.0.0.1:8899/adblock";
const ID_BASE = 100000; // far above the static ids (1..n in rules.json)
const RESOURCE_TYPES = [
  "script", "image", "xmlhttprequest", "sub_frame", "ping",
  "media", "object", "other", "stylesheet", "font", "websocket",
];

async function sync() {
  let payload;
  try {
    const res = await fetch(API, { cache: "no-store" }); // GET: /adblock is a read
    if (!res.ok) return;
    payload = await res.json();
  } catch {
    return; // daemon down: the static base is still armed
  }
  const filters = Array.isArray(payload.rules) ? payload.rules : [];
  const rules = filters.map((filter, i) => ({
    id: ID_BASE + i,
    priority: 1,
    action: { type: "block" },
    condition: { urlFilter: filter, resourceTypes: RESOURCE_TYPES },
  }));
  const old = await chrome.declarativeNetRequest.getDynamicRules();
  await chrome.declarativeNetRequest.updateDynamicRules({
    removeRuleIds: old.map((r) => r.id),
    addRules: rules,
  });
}

chrome.runtime.onInstalled.addListener(sync);
chrome.runtime.onStartup.addListener(sync);
chrome.alarms.create("mudra-adblock-sync", { periodInMinutes: 5 });
chrome.alarms.onAlarm.addListener((a) => {
  if (a.name === "mudra-adblock-sync") sync();
});
sync();