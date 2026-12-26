import { defineConfig } from "vitest/config";

// Only this app's tests; reference/vendor/ holds other projects' test files.
export default defineConfig({
  test: { include: ["src/**/*.test.ts"] },
});
