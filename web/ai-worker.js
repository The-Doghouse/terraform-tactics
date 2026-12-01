// The AI worker (#377): a second copy of the game's wasm module that plans AI moves off the
// page's thread. The page posts postcard-encoded messages; `tt_ai_worker` answers each.
// In a worker the module's `main` sees no window and returns at once.
import init, { tt_ai_worker } from './tt.js';

const ready = init();
self.onmessage = async (e) => {
  await ready;
  const reply = tt_ai_worker(new Uint8Array(e.data));
  self.postMessage(reply, [reply.buffer]);
};
