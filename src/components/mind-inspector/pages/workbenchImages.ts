// Keep binary data out of localStorage. An attachment is only valid in its original draft.
export const imageKey = (owner: string, id: string) => JSON.stringify([owner, id]);

const STORE = 'attachments';
function openImages(): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open('vivian.workbench.images', 1);
    request.onupgradeneeded = () => request.result.createObjectStore(STORE);
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
    request.onblocked = () => reject(new Error('Could not open draft images'));
  });
}

async function access(mode: IDBTransactionMode, run: (images: IDBObjectStore) => void) {
  const db = await openImages();
  try {
    await new Promise<void>((resolve, reject) => {
      const tx = db.transaction(STORE, mode);
      tx.oncomplete = () => resolve();
      tx.onabort = () => reject(tx.error);
      run(tx.objectStore(STORE));
    });
  } finally {
    db.close();
  }
}

export async function loadDraftImages(keys: Set<string>) {
  const result = new Map<string, File>();
  if (keys.size) await access('readonly', images => {
    for (const key of keys) {
      const request = images.get(key);
      request.onsuccess = () => {
        if (request.result instanceof File) result.set(key, request.result);
      };
    }
  });
  return result;
}

// Serialize updates so a slow paste cannot recreate an image after sending or removing it.
// The inspector has one shared snapshot. Unchanged files keep their original records.
let lastWrite = Promise.resolve();
export function saveDraftImages(files: Map<string, File>) {
  const write = lastWrite.then(() => access('readwrite', images => {
    const request = images.getAllKeys();
    request.onsuccess = () => {
      const existing = new Set(request.result);
      for (const key of existing) {
        if (typeof key !== 'string' || !files.has(key)) images.delete(key);
      }
      for (const [key, file] of files) {
        if (!existing.has(key)) images.put(file, key);
      }
    };
  }));
  lastWrite = write.catch(() => {});
  return write;
}
