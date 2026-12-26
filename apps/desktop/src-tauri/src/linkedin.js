// Runs in Savant's LinkedIn window only, never in Savant's own. It reads what LinkedIn's site
// already shows you, the way the site itself asks LinkedIn for it, and keeps the answers until the
// app collects them (`window.__savant.take()`, run from the app with eval). Nothing here can call
// into Savant: the app asks, the page answers.
(() => {
  if (window.top !== window || window.__savant) return;

  // The messaging queries LinkedIn's own page makes, each with the variables it sent: their ids
  // change when LinkedIn ships, and each id only takes its own variables (anything else is
  // answered 400). The last known ones are the fallback.
  const seen = { conversations: [], messages: [] };
  const KNOWN = {
    conversations: "messengerConversations.0d5e6781bbee71c3e51c8843c6519f48",
    messages: "messengerMessages.5846eeb71c981f11e0134cb6626cc314",
  };
  const note = (url) => {
    const m = /[?&]queryId=(messenger(Conversations|Messages)\.[0-9a-f]+)/.exec(String(url));
    if (!m) return;
    const variables = (/[?&]variables=([^&#]*)/.exec(String(url)) || [])[1] || "";
    const list = seen[m[2] === "Conversations" ? "conversations" : "messages"];
    if (!list.some((q) => q.id === m[1] && q.variables === variables)) list.push({ id: m[1], variables });
  };
  try {
    performance.setResourceTimingBufferSize(5000);
    new PerformanceObserver((list) => list.getEntries().forEach((e) => note(e.name))).observe({ type: "resource", buffered: true });
  } catch (_) {}

  const queue = [];
  let running = false;
  const emit = (event) => queue.push(event);
  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
  const csrf = () => (/JSESSIONID="?([^";]+)"?/.exec(document.cookie) || [])[1] || "";
  const signedIn = () => !!csrf() && !/^\/(login|checkpoint|uas|authwall|signup)/.test(location.pathname);

  async function voyager(path, graphql) {
    const response = await fetch("https://www.linkedin.com/voyager/api" + path, {
      credentials: "include",
      headers: {
        "csrf-token": csrf(),
        "x-restli-protocol-version": "2.0.0",
        accept: graphql ? "application/graphql" : "application/vnd.linkedin.normalized+json+2.1",
      },
    });
    if (response.status === 429) throw { kind: "slow_down" };
    if (response.status === 401 || response.status === 403) throw { kind: "signed_out" };
    if (!response.ok) throw { kind: "failed", status: response.status, detail: "LinkedIn answered " + response.status };
    return response.json();
  }

  function elements(json) {
    const data = (json && json.data) || {};
    if (Array.isArray(data.elements)) return data.elements;
    for (const value of Object.values(data)) if (value && Array.isArray(value.elements)) return value.elements;
    return [];
  }

  // LinkedIn reads ( ) , : in a variable's value as structure, so inside a value each is escaped
  // (encodeURIComponent leaves the brackets as they are).
  const enc = (value) => encodeURIComponent(value).replace(/[!'()*]/g, (c) => "%" + c.charCodeAt(0).toString(16).toUpperCase());

  // A query's variables, split at the top level: "(a:1,b:(c:2))" gives [["a", "1"], ["b", "(c:2)"]].
  function parts(variables) {
    const inner = variables.startsWith("(") && variables.endsWith(")") ? variables.slice(1, -1) : variables;
    const out = [];
    let depth = 0;
    let start = 0;
    for (let i = 0; i <= inner.length; i++) {
      const ch = inner[i];
      if (ch === "(") depth++;
      else if (ch === ")") depth--;
      if (i === inner.length || (ch === "," && depth === 0)) {
        const part = inner.slice(start, i);
        const colon = part.indexOf(":");
        if (colon > 0) out.push([part.slice(0, colon), part.slice(colon + 1)]);
        start = i + 1;
      }
    }
    return out;
  }

  // Ways to ask for the conversation list, likeliest first: the queries the page itself just made,
  // with their own variables (the inbox one, which pages back, before any other), then the last
  // known one. Where the page stopped (a sync token, a page) is left out, to start from the newest.
  function listWays(mailbox) {
    const own = seen.conversations
      .map((q) => ({ id: q.id, fields: parts(q.variables).filter(([name]) => !["syncToken", "lastUpdatedBefore", "nextCursor"].includes(name)) }))
      .filter((q) => q.fields.some(([name]) => name === "mailboxUrn"));
    const pages = (q) => q.fields.some(([name]) => name === "query");
    own.sort((a, b) => pages(b) - pages(a));
    own.push({ id: KNOWN.conversations, fields: [["mailboxUrn", ""]] });
    const ways = own.map((q) => ({
      shape: q.id + "(" + q.fields.map(([name]) => name).join(",") + ")",
      pages: pages(q),
      path: (before) => {
        const fields = q.fields.map(([name, value]) => name + ":" + (name === "mailboxUrn" ? enc(mailbox) : value));
        if (before) fields.push("lastUpdatedBefore:" + before);
        return "/voyagerMessagingGraphQL/graphql?queryId=" + q.id + "&variables=(" + fields.join(",") + ")";
      },
    }));
    return ways.filter((way, i) => ways.findIndex((other) => other.shape === way.shape) === i);
  }

  // Ways to ask for one conversation's newest messages: the page's own query for exactly that, then
  // the last known one.
  function threadWays() {
    const own = seen.messages.filter((q) => parts(q.variables).map(([name]) => name).join() === "conversationUrn").map((q) => q.id);
    return [...new Set([...own, KNOWN.messages])].map((id) => ({
      shape: id + "(conversationUrn)",
      path: (urn) => "/voyagerMessagingGraphQL/graphql?queryId=" + id + "&variables=(conversationUrn:" + enc(urn) + ")",
    }));
  }

  // Asks each way in turn until LinkedIn takes one. When it takes none, the error names the ways
  // tried (query and variable names only), so the sync's line says what to look at.
  async function firstTaken(ways, ask, what) {
    for (let i = 0; i < ways.length; i++) {
      if (i > 0) await sleep(1000);
      try {
        return { way: ways[i], json: await ask(ways[i]) };
      } catch (e) {
        if (!(e && e.kind === "failed" && e.status === 400)) throw e;
      }
    }
    throw { kind: "failed", detail: "LinkedIn answered 400 to " + what + ", asked as " + ways.map((way) => way.shape).join(" and ") };
  }

  // Conversations that changed after `since` (milliseconds), newest first, with their newest
  // messages; a second between asks, as a person reading would.
  async function messages({ mailbox, since, pages }) {
    for (let i = 0; i < 20 && !(seen.conversations.length && seen.messages.length); i++) await sleep(500);
    let lists = listWays(mailbox);
    let threads = threadWays();
    let before = null;
    for (let page = 0; page < pages; page++) {
      const listed = await firstTaken(lists, (way) => voyager(way.path(before), true), "the conversation list");
      // What worked once is how the rest is asked.
      lists = [listed.way];
      emit({ type: "conversations", json: listed.json });
      const found = elements(listed.json);
      if (!found.length) return;
      let reachedOld = false;
      for (const conversation of found) {
        if ((conversation.lastActivityAt || 0) <= since) {
          reachedOld = true;
          continue;
        }
        await sleep(1000);
        const read = await firstTaken(threads, (way) => voyager(way.path(conversation.entityUrn), true), "a conversation's messages");
        threads = [read.way];
        emit({ type: "messages", conversation: conversation.entityUrn, json: read.json });
      }
      const oldest = Math.min(...found.map((c) => c.lastActivityAt || Infinity));
      // Only the inbox query pages back; any other gives the newest conversations once.
      if (reachedOld || !isFinite(oldest) || !listed.way.pages) return;
      before = oldest;
      await sleep(1000);
    }
  }

  // LinkedIn's "Download your data" page (and any frame of it on linkedin.com): is the archive
  // ready (then download it when asked), being prepared, or yet to be asked for?
  function documents(doc, out) {
    out.push(doc);
    for (const frame of doc.querySelectorAll("iframe")) {
      try {
        if (frame.contentDocument) documents(frame.contentDocument, out);
      } catch (_) {}
    }
    return out;
  }
  function archive(download) {
    const docs = documents(document, []);
    const controls = docs.flatMap((d) => [...d.querySelectorAll("button, a")]);
    const labelled = (pattern) => controls.find((el) => pattern.test((el.innerText || el.textContent || "").trim()));
    const ready = labelled(/^download archive$/i) || labelled(/download archive/i);
    if (ready) {
      if (download) ready.click();
      return { state: "ready" };
    }
    const text = docs.map((d) => (d.body && d.body.innerText) || "").join("\n");
    if (/being prepared|preparing your|in progress|we.ll (e-?mail|notify) you|we will (e-?mail|notify) you/i.test(text)) return { state: "preparing" };
    if (labelled(/request archive/i)) return { state: "can_request" };
    return { state: "unknown" };
  }

  function job(work) {
    if (running) return false;
    running = true;
    Promise.resolve()
      .then(work)
      .catch((e) => emit({ type: "error", kind: (e && e.kind) || "failed", detail: String((e && (e.detail || e.message)) || e) }))
      .finally(() => {
        emit({ type: "done" });
        running = false;
      });
    return true;
  }

  Object.defineProperty(window, "__savant", {
    value: Object.freeze({
      state: () => ({ url: location.href, loaded: document.readyState === "complete", signedIn: signedIn() }),
      me: () => job(async () => emit({ type: "me", json: await voyager("/me", false) })),
      messages: (args) => job(() => messages(args)),
      archive,
      take: () => ({ events: queue.splice(0), running }),
    }),
  });
})();
