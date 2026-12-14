import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";

// Tauri expects a fixed port; the browser preview uses the built-in mock backend.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  // Cargo writes there while the app runs: watching it can freeze the server.
  server: { port: 5173, strictPort: true, watch: { ignored: ["**/target/**", "**/publish/**"] } },
  build: { target: "es2022", outDir: "dist" },
  test: { environment: "node", include: ["src/**/*.test.ts", "server/test/**/*.test.ts", "site/**/*.test.ts"] },
});
