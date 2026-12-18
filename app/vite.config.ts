import { defineConfig } from 'vitest/config';
import react from '@vitejs/plugin-react';

// Build runs inside scripts/agent-safe-run.py: app/ is read-only there, so cache and output go
// to the private tmpfs (scripts/build.mjs sets outDir); scripts/app-build.py installs app/dist.
export default defineConfig({
  base: '/app/',
  plugins: [react()],
  cacheDir: '/tmp/kapi-app-vite-cache',
  build: {
    emptyOutDir: true,
    assetsInlineLimit: 0, // CSP: no data: URLs
    sourcemap: false,
    modulePreload: { polyfill: false }, // CSP: no inline script
    // Ortak kütüphaneler ayrı, uzun ömürlü parçalar olur (sayfa parçaları değişince önbellekten gelirler).
    // Parça adları `assets/<ad>-<hash>.js` kalır (sunucudaki immutable önbellek kuralı buna bağlı).
    rolldownOptions: {
      output: {
        codeSplitting: {
          groups: [
            { name: 'vendor-react', test: /node_modules[\\/](react|react-dom|scheduler)[\\/]/, priority: 30 },
            { name: 'vendor-router', test: /node_modules[\\/]react-router[\\/]/, priority: 20 },
            { name: 'vendor-motion', test: /node_modules[\\/](motion|motion-dom|motion-utils|framer-motion)[\\/]/, priority: 20 },
            { name: 'vendor-charts', test: /node_modules[\\/](recharts|d3-[^\\/]+|victory-vendor|internmap|decimal\.js-light|es-toolkit|immer|reselect|redux|react-redux|@reduxjs)[\\/]/, priority: 20 },
          ],
        },
      },
    },
  },
  // Testler repo kökündeki şema/harness dosyalarını `?raw` ile okur (yalnız test; derlemeye girmez).
  server: { fs: { allow: ['..'] } },
  test: {
    environment: 'jsdom',
    include: ['src/**/*.test.{ts,tsx}'],
  },
});
