// Setup deadlines are separate from destination loading and proxy recovery.
// The engine files are about 1.2 MB compressed, so slow links get longer for them.
const engineDownloadLimit = 75000;
// A connection ticket lasts 30 seconds from just before the start command. After
// this long, ask for a new one instead of opening a connection that is refused.
const ticketReuseLimit = 20000;
async function runtimeDeadline(task, message, milliseconds = 12000) {
  let timer;
  try {
    return await Promise.race([Promise.resolve().then(task), new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(message)), milliseconds);
    })]);
  } finally { clearTimeout(timer); }
}

async function waitForRuntimeWorker(workerUrl) {
  const workers = navigator.serviceWorker;
  const controlled = () => workers.controller?.scriptURL === new URL(workerUrl, location.href).href;
  if (controlled()) return;
  let changed;
  try {
    await runtimeDeadline(() => new Promise(resolve => {
      changed = () => { if (controlled()) resolve(); };
      workers.addEventListener('controllerchange', changed);
      changed();
    }), 'The browser did not activate its service worker. Open this page in a full browser and select Reload.');
  } finally { if (changed) workers.removeEventListener('controllerchange', changed); }
}
