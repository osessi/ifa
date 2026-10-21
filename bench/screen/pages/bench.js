// Shared by every bench page: saves the page state on the bench server and logs each real
// input event (time only, never what was typed) so the runner can count steps and gaps.
const page = location.pathname.replace(/^\/|\.html$/g, '');
const post = (path, body) => fetch(`${path}?page=${page}`, { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify(body) });
export const save = (state) => post('/state', state);
let wheelTimer = 0;
for (const type of ['click', 'keydown', 'wheel']) {
  addEventListener(
    type,
    (e) => {
      if (type !== 'wheel') return void post('/event', { type, trusted: e.isTrusted });
      clearTimeout(wheelTimer);
      wheelTimer = setTimeout(() => post('/event', { type, trusted: e.isTrusted }), 300);
    },
    { capture: true, passive: true },
  );
}
