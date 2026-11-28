import { defineConfig } from 'vite'

export default defineConfig({
  base: './',
  build: {
    rollupOptions: {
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
