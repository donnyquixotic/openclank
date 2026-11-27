// Takes the pairing link out of the address, and so out of history, before
// anything else loads, then starts the page with it.
const link = location.hash.slice(1);
history.replaceState(null, "", location.pathname);
const page = await import("./openclank_page.js");
await page.default();
page.start(link);
