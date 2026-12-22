// The sign-in page of Fleet Web. (A file of its own: the pages allow no inline scripts.)
const $ = (i) => document.getElementById(i);
let setup = false;
fetch('/api/auth').then((r) => r.json()).then((j) => {
  if (j.state === 'ok') return location.reload();
  setup = j.state === 'setup';
  $('m').textContent = setup ? 'First time here. Choose a password to protect your computers (8 or more characters).' : 'Enter your password to continue.';
  $('p2').hidden = !setup;
  $('p').autocomplete = setup ? 'new-password' : 'current-password';
});
$('f').onsubmit = async (ev) => {
  ev.preventDefault(); $('e').textContent = '';
  if (setup && $('p').value !== $('p2').value) return ($('e').textContent = 'The two passwords are different.');
  $('b').disabled = true;
  try {
    const r = await fetch('/api/login', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ password: $('p').value }) });
    const j = await r.json();
    if (r.ok) return location.reload();
    $('e').textContent = j.error || 'Could not sign in.';
  } catch { $('e').textContent = 'Could not reach the server.'; }
  $('b').disabled = false;
};
