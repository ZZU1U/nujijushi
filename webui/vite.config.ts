import { defineConfig } from 'vite'

export default defineConfig({
  base: './',
  build: {
    license: { fileName: 'assets/dependencies-LICENSE.md' },
    rolldownOptions: {
      // Both entries run in the browser. Motion's React Server Components directives add no behavior here.
      checks: { moduleLevelDirective: false },
      input: {
        admin: 'index.html',
        app: 'app.html',
      },
    },
  },
  server: {
    proxy: {
      '/api': 'http://127.0.0.1:8788',
      '/media': 'http://127.0.0.1:8788',
      '/thumb': 'http://127.0.0.1:8788',
    },
  },
})
