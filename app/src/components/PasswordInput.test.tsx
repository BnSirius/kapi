import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { useState } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { setLang } from '../lib/i18n';
import { PasswordInput } from './PasswordInput';

afterEach(() => {
  cleanup();
  setLang('tr');
});

function Harness({ onValue }: { onValue?: (v: string) => void }) {
  const [v, setV] = useState('');
  const [shown, setShown] = useState(false);
  onValue?.(v);
  return (
    <>
      <label htmlFor="a">Parola</label>
      <PasswordInput id="a" autoComplete="new-password" value={v} onChange={setV} shown={shown} onShownChange={setShown} controls={['b']} />
      <label htmlFor="b">Tekrar</label>
      <PasswordInput id="b" autoComplete="new-password" value="" onChange={() => {}} shown={shown} hideToggle />
    </>
  );
}

const caps = (on: boolean) => ({ modifierCapsLock: on });

describe('PasswordInput', () => {
  it('Caps Lock uyarısı keydown/keyup ile görünür ve kapanır', () => {
    render(<Harness />);
    const input = screen.getByLabelText('Parola');
    const status = document.getElementById('a-caps')!;
    expect(status.getAttribute('role')).toBe('status');
    expect(status.textContent).toBe('');
    fireEvent.keyDown(input, { key: 'A', ...caps(true) });
    expect(status.textContent).toMatch(/Caps Lock açık/);
    fireEvent.keyUp(input, { key: 'CapsLock', ...caps(false) });
    expect(status.textContent).toBe('');
    fireEvent.keyDown(input, { key: 'A', ...caps(true) });
    fireEvent.blur(input);
    expect(status.textContent).toBe('');
  });

  it('uyarı İngilizce de çıkar', () => {
    setLang('en');
    render(<Harness />);
    fireEvent.keyDown(screen.getByLabelText('Parola'), { key: 'A', ...caps(true) });
    expect(document.getElementById('a-caps')!.textContent).toMatch(/Caps Lock is on/);
  });

  it('göster/gizle type ve aria-pressed değiştirir, odak ve değer korunur', () => {
    const seen: string[] = [];
    render(<Harness onValue={(v) => seen.push(v)} />);
    const input = screen.getByLabelText('Parola') as HTMLInputElement;
    const again = screen.getByLabelText('Tekrar') as HTMLInputElement;
    fireEvent.change(input, { target: { value: ' Aa bB 1!' } });
    input.focus();
    const btn = screen.getByRole('button', { name: 'Parolayı göster' });
    expect(btn.getAttribute('type')).toBe('button');
    expect(btn.getAttribute('aria-pressed')).toBe('false');
    expect(btn.getAttribute('aria-controls')).toBe('a b');
    fireEvent.click(btn);
    expect(input.type).toBe('text');
    expect(again.type).toBe('text');
    expect(screen.getByRole('button', { name: 'Parolayı gizle' }).getAttribute('aria-pressed')).toBe('true');
    expect(input.value).toBe(' Aa bB 1!');
    fireEvent.click(screen.getByRole('button', { name: 'Parolayı gizle' }));
    expect(input.type).toBe('password');
    expect(seen[seen.length - 1]).toBe(' Aa bB 1!');
  });

  it('kendi durumuyla da çalışır', () => {
    const fn = vi.fn();
    render(<PasswordInput id="c" autoComplete="current-password" value="x" onChange={fn} />);
    fireEvent.click(screen.getByRole('button', { name: 'Parolayı göster' }));
    expect((document.getElementById('c') as HTMLInputElement).type).toBe('text');
  });
});
