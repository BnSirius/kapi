// Koruma: sahte sunucuların tarayıcı yapıştırması URL parametrelerini createMock'a eksiksiz aktarır
// (tek tek listelenen parametre unutulunca tarayıcıda sessizce çalışmıyordu). Yapay veri, ağ yok.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import test from 'node:test';
import vm from 'node:vm';

for (const name of ['panel-harness', 'app-harness']) {
  test(`${name}: kaynaktaki her options.<ad> URL'den createMock'a ulaşır`, async () => {
    const source = await readFile(new URL(`../../scripts/${name}/mock.js`, import.meta.url), 'utf8');
    const names = [...new Set([...source.matchAll(/\boptions\.([a-zA-Z_]\w*)/g)].map(m => m[1]))];
    assert.ok(names.length >= 5, 'seçenek adları bulunamadı');
    const hooked = source.replace('function createMock(', 'function createMock(...a) { globalThis.__seen = a[0]; return __orig(...a); }\n  function __orig(');
    assert.notEqual(hooked, source, 'createMock bildirimi bulunamadı');
    const search = '?' + names.map(n => `${n}=deger-${n}`).join('&');
    const location = { search, href: 'http://127.0.0.1:1/x' + search, origin: 'http://127.0.0.1:1' };
    const sandbox = { console, URL, URLSearchParams, location, document: { cookie: '' }, Headers, DOMException, setTimeout, clearTimeout };
    sandbox.fetch = async () => ({});
    sandbox.window = sandbox;
    sandbox.globalThis = sandbox;
    sandbox.__KAPI_MOCK_CATALOG = {};
    vm.createContext(sandbox);
    try { vm.runInContext(hooked, sandbox); } catch (e) { /* createMock yapay katalog olmadan atabilir; seçenekler zaten yakalandı */ }
    assert.ok(sandbox.__seen, 'createMock tarayıcı yapıştırmasından çağrılmadı');
    for (const n of names) assert.equal(sandbox.__seen[n], `deger-${n}`, `${name}: ${n} URL'den aktarılmıyor`);
  });
}
