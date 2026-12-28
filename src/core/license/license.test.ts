// Round-trip do licenciamento PRO com par gerado em tempo de teste.
import { describe, it, expect, vi } from 'vitest';
import {
  buildLicensePayload, encodeLicenseKey, base32Decode, keyBelongsToContact,
  verifyLicenseKey, isLicenseGenuine, LICENSE_KEY_PREFIX,
} from './license';
import { saveLicense, getLicense } from './licenseStore';

async function freshPair() {
  const pair = await crypto.subtle.generateKey(
    { name: 'ECDSA', namedCurve: 'P-256' }, true, ['sign', 'verify']);
  const spki = Buffer.from(await crypto.subtle.exportKey('spki', pair.publicKey)).toString('base64');
  return { pair, spki };
}

async function mint(pair: CryptoKeyPair, name: string, exp: number): Promise<string> {
  const payload = buildLicensePayload(name, exp);
  const sig = new Uint8Array(await crypto.subtle.sign(
    { name: 'ECDSA', hash: 'SHA-256' }, pair.privateKey, payload as ArrayBuffer));
  return encodeLicenseKey(payload, sig);
}

describe('license PRO', () => {
  it('aceita chave legítima vitalícia com nome', async () => {
    const { pair, spki } = await freshPair();
    const chk = await verifyLicenseKey(await mint(pair, 'Cliente Teste', 0), spki);
    expect(chk.valid).toBe(true);
    expect(chk.name).toBe('Cliente Teste');
    expect(chk.plan).toBe('PRO');
    expect(chk.expiresAt).toBe(0);
  });

  it('rejeita byte adulterado (assinatura)', async () => {
    const { pair, spki } = await freshPair();
    const key = await mint(pair, 'X', 0);
    const raw = base32Decode(key.slice(LICENSE_KEY_PREFIX.length + 1))!;
    raw[10] ^= 0xff;
    const { base32Encode } = await import('./license');
    const g: string[] = [];
    const b32 = base32Encode(raw);
    for (let i = 0; i < b32.length; i += 4) g.push(b32.slice(i, i + 4));
    const chk = await verifyLicenseKey(`${LICENSE_KEY_PREFIX}-${g.join('-')}`, spki);
    expect(chk.valid).toBe(false);
    expect(chk.error).toBe('signature');
  });

  it('rejeita 1 caractere digitável trocado (teste do usuário)', async () => {
    const { pair, spki } = await freshPair();
    const key = await mint(pair, 'cliente.exemplo@teste.com', 0);
    const idx = key.indexOf('-') + 5;
    const alphabet = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
    const tampered = key.slice(0, idx) + alphabet[(alphabet.indexOf(key[idx]) + 1) % alphabet.length] + key.slice(idx + 1);
    expect(tampered).not.toBe(key);
    const chk = await verifyLicenseKey(tampered, spki);
    expect(chk.valid).toBe(false);
    expect(chk.error).toBe('signature');
  });

  it('rejeita chave de outro par', async () => {
    const a = await freshPair();
    const b = await freshPair();
    const chk = await verifyLicenseKey(await mint(a.pair, 'Y', 0), b.spki);
    expect(chk.valid).toBe(false);
    expect(chk.error).toBe('signature');
  });

  it('rejeita expirada e aceita futura', async () => {
    const { pair, spki } = await freshPair();
    const now = Math.floor(Date.now() / 1000);
    expect((await verifyLicenseKey(await mint(pair, 'Z', now - 60), spki)).error).toBe('expired');
    expect((await verifyLicenseKey(await mint(pair, 'Z', now + 86400), spki)).valid).toBe(true);
  });

  it('rejeita formato inválido e sem pública configurada', async () => {
    const { pair } = await freshPair();
    expect((await verifyLicenseKey('lixo', 'AAAA')).error).toBe('format');
    expect((await verifyLicenseKey(await mint(pair, 'W', 0), '')).error).toBe('unconfigured');
  });

  it('chave só ativa com o e-mail do comprador', async () => {
    const { pair, spki } = await freshPair();
    const key = await mint(pair, 'dono@email.com', 0);
    const chk = await verifyLicenseKey(key, spki);
    expect(chk.valid).toBe(true);
    expect(keyBelongsToContact(chk.name, 'dono@email.com')).toBe(true);
    expect(keyBelongsToContact(chk.name, 'DONO@email.com')).toBe(true);
    expect(keyBelongsToContact(chk.name, 'outro@email.com')).toBe(false);
    expect(keyBelongsToContact(chk.name, '')).toBe(false);
  });

  it('licença forjada no armazenamento é recusada e limpa', async () => {
    const map = new Map<string, string>();
    (globalThis as unknown as { localStorage: Storage }).localStorage = {
      getItem: (k: string) => map.get(k) ?? null,
      setItem: (k: string, v: string) => { map.set(k, v); },
      removeItem: (k: string) => { map.delete(k); },
      clear: () => map.clear(),
      key: () => null,
      length: 0,
    };
    saveLicense({
      key: 'LF1-AAAA-AAAA',
      name: 'Forjado',
      plan: 'PRO',
      expiresAt: 0,
      activatedAt: new Date().toISOString(),
      contact: '',
    });
    expect(await isLicenseGenuine()).toBe(false);
    expect(getLicense()).toBeNull();
  });

  it('não reaproveita a verificação em cache para uma chave diferente salva em menos de 60s', async () => {
    const map = new Map<string, string>();
    (globalThis as unknown as { localStorage: Storage }).localStorage = {
      getItem: (k: string) => map.get(k) ?? null,
      setItem: (k: string, v: string) => { map.set(k, v); },
      removeItem: (k: string) => { map.delete(k); },
      clear: () => map.clear(),
      key: () => null,
      length: 0,
    };
    const { pair } = await freshPair();
    const exp = Math.floor(Date.now() / 1000) + 3600;
    const keyA = await mint(pair, 'Cliente A', exp);
    const keyB = await mint(pair, 'Cliente B', exp);
    saveLicense({
      key: keyA,
      name: 'Cliente A',
      plan: 'PRO',
      expiresAt: exp,
      activatedAt: new Date().toISOString(),
      contact: '',
    });
    const spy = vi.spyOn(crypto.subtle, 'verify')
      .mockResolvedValueOnce(true)
      .mockResolvedValueOnce(false);
    try {
      expect(await isLicenseGenuine()).toBe(true);
      saveLicense({
        key: keyB,
        name: 'Cliente B',
        plan: 'PRO',
        expiresAt: exp,
        activatedAt: new Date().toISOString(),
        contact: '',
      });
      expect(await isLicenseGenuine()).toBe(false);
      expect(spy).toHaveBeenCalledTimes(2);
      expect(getLicense()).toBeNull();
    } finally {
      spy.mockRestore();
    }
  });
});
