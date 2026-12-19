import { resolve } from "node:path";
import solid from "vite-plugin-solid";
import { defineConfig, type Plugin } from "vite";
import { attachMockOrProxy } from "./mock-api.ts";

function kubeuiApi(): Plugin {
  const root = resolve(import.meta.dirname, "..");
  return {
    name: "kubeui-api",
    configureServer(server) {
      server.middlewares.use(attachMockOrProxy(root));
    },
    configurePreviewServer(server) {
      server.middlewares.use(attachMockOrProxy(root));
    },
  };
}

export default defineConfig({
  plugins: [solid(), kubeuiApi()],
  server: {
    host: "127.0.0.1",
    port: 5173,
    strictPort: true,
  },
  preview: {
    host: "127.0.0.1",
    port: 4173,
  },
  build: {
    target: "es2022",
    sourcemap: false,
  },
});
