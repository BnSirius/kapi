// server-note.mjs'in İngilizce çalıştırması: dil modül yüklenirken bir kez okunduğundan ayrı süreç/dosya gerekir.
process.env.KAPI_TEST_LANG = 'en';
await import('./server-note.mjs');
