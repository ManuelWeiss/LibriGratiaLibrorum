// Reader placeholder frame (Phase 4 slice 1, dev-fallback only).
// Rendered inside <iframe sandbox="allow-scripts">: it receives the
// book bytes from the cookie-authed parent via postMessage and
// shows the title plus an actionable "not configured" message
// (Phase 5 — no raw MIME/byte counts to users; the message names
// the reader origin config keys so the operator can act). epub.js
// replaces this in slice 2 on the isolated reader origin; this
// file is never the shipped default. All rendering is text nodes
// (no innerHTML).

function text(value) {
  return document.createTextNode(String(value));
}

function renderBook(data) {
  const host = document.querySelector("#reader-placeholder");
  if (!host) return;
  host.replaceChildren();
  const heading = document.createElement("h1");
  heading.append(text(data.title));
  // Friendly fallback (Phase 5): no raw MIME/byte counts to users.
  // The feature is code-complete; this frame renders only when no
  // reader origin is configured (dev-fallback), so the note says
  // so and names the config keys an operator must set.
  const note = document.createElement("p");
  note.append(
    text(
      "In-browser reading is not configured on this server (no reader origin). Set reader_base_url (or LGL_READER_BASE_URL) to a second hostname — see README. You can still download the book file and read it in your e-reader app.",
    ),
  );
  host.append(heading, note);
}

window.addEventListener("message", (event) => {
  // The frame is sandboxed `allow-scripts` only, so its origin is
  // opaque (`location.origin === "null"`) in both dev-fallback and
  // isolated modes: origin-string validation cannot work here.
  // Accept only messages from the embedding parent window itself;
  // the parent's payload carries book bytes (plus the saved
  // position for restore, ignored here), no credentials.
  if (event.source !== window.parent) return;
  const data = event.data;
  if (!data || typeof data !== "object") return;
  if (data.type !== "lgl:book") return;
  if (typeof data.mime !== "string" || typeof data.title !== "string") return;
  if (!(data.buffer instanceof ArrayBuffer)) return;
  renderBook(data);
});
