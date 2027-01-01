// Opens the Android app's bridge door before any other module reads CouchAndroid.
// Android exposes injected objects in every frame (including trailer iframes), so newer
// apps place a door with enter(word) that returns the real bridge only to the main page.
export function openDoor() {
  try {
    const door = globalThis.CouchAndroid;
    if (door && typeof door.enter === 'function') {
      const word = typeof globalThis.__couchWord === 'string' ? globalThis.__couchWord : null;
      const real = door.enter(word);
      if (real && typeof real === 'object') globalThis.CouchAndroid = real;
    }
  } catch {
    // Refused or throwing door: leave CouchAndroid untouched.
  } finally {
    try { delete globalThis.__couchWord; } catch { /* ignore */ }
  }
}

openDoor();
