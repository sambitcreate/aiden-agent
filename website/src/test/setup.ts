import { vi } from "vitest";

(
  globalThis as typeof globalThis & { IS_REACT_ACT_ENVIRONMENT?: boolean }
).IS_REACT_ACT_ENVIRONMENT = true;

const mediaQueryLists = new Map<
  string,
  {
    matches: boolean;
    listeners: Set<(event: MediaQueryListEvent) => void>;
  }
>();

Object.defineProperty(window, "matchMedia", {
  writable: true,
  value: vi.fn().mockImplementation((query: string) => {
    if (!mediaQueryLists.has(query)) {
      mediaQueryLists.set(query, { matches: false, listeners: new Set() });
    }

    const state = mediaQueryLists.get(query);
    if (!state) throw new Error(`Missing test media query state for ${query}`);

    return {
      get matches() {
        return state.matches;
      },
      media: query,
      onchange: null,
      addEventListener: vi.fn((_event: string, listener: (event: MediaQueryListEvent) => void) => {
        state.listeners.add(listener);
      }),
      removeEventListener: vi.fn(
        (_event: string, listener: (event: MediaQueryListEvent) => void) => {
          state.listeners.delete(listener);
        },
      ),
      addListener: vi.fn((listener: (event: MediaQueryListEvent) => void) => {
        state.listeners.add(listener);
      }),
      removeListener: vi.fn((listener: (event: MediaQueryListEvent) => void) => {
        state.listeners.delete(listener);
      }),
      dispatchEvent: vi.fn((event: MediaQueryListEvent) => {
        state.listeners.forEach((listener) => listener(event));
        return true;
      }),
    };
  }),
});

class TestResizeObserver {
  observe = vi.fn();
  unobserve = vi.fn();
  disconnect = vi.fn();
}

Object.defineProperty(window, "ResizeObserver", {
  writable: true,
  value: TestResizeObserver,
});

Object.defineProperty(globalThis, "ResizeObserver", {
  writable: true,
  value: TestResizeObserver,
});
