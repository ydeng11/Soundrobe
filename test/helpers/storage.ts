/**
 * An in-memory `window.localStorage`, because the jsdom environment does not
 * always provide one. Call the returned function to put the original back.
 */
export function installMemoryStorage(initial: Record<string, string> = {}): () => void {
  const entries = new Map(Object.entries(initial));
  const storage = {
    getItem: (key: string) => entries.get(key) ?? null,
    setItem: (key: string, value: string) => void entries.set(key, String(value)),
    removeItem: (key: string) => void entries.delete(key),
    clear: () => entries.clear(),
  };
  const descriptor = Object.getOwnPropertyDescriptor(window, "localStorage");
  Object.defineProperty(window, "localStorage", { configurable: true, value: storage });
  return () => {
    if (descriptor) Object.defineProperty(window, "localStorage", descriptor);
    else Reflect.deleteProperty(window, "localStorage");
  };
}
