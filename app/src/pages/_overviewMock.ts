// Sayfa testleri için: harness mock'unu (scripts/app-harness/mock.js) fetch'in yerine koyar. Yalnız yapay veri.
import { vi } from 'vitest';
import catalogJson from '../../../scripts/app-harness/catalog.json';
import mockSource from '../../../scripts/app-harness/mock.js?raw';
import { clearQueryCache } from '../api/useQuery';

interface MockResult { status: number; body: unknown; headers: Record<string, string> }
interface Mock { request(url: string, init?: { method?: string }): Promise<MockResult>; toResponse(r: MockResult): Response }

export function installMock(options: Record<string, string> = {}): Mock {
  const scope: Record<string, unknown> = { __KAPI_MOCK_CATALOG: catalogJson };
  new Function('window', mockSource)(scope);
  const mock = (scope.__kapiAppMock as { createMock(o: object, s: object): Mock }).createMock(options, scope);
  clearQueryCache();
  vi.stubGlobal('fetch', (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === 'string' ? input : input instanceof URL ? input.toString() : input.url;
    return mock.request(url, init).then((r) => mock.toResponse(r));
  });
  vi.stubGlobal('matchMedia', (q: string) => ({ matches: false, media: q, addEventListener() {}, removeEventListener() {}, addListener() {}, removeListener() {}, onchange: null, dispatchEvent: () => false }));
  return mock;
}
