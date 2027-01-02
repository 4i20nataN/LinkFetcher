// Testes do Worker de produção (server/worker/worker.mjs) — o que está no ar
// e nunca foi coberto: HMAC do webhook, emissão LF1 e as rotas de entrada.
// O round-trip da chave usa o MESMO verificador do app
// (src/core/license/license.ts): se Worker e cliente divergirem no formato,
// este teste falha. Roda junto com `npm test` (vitest).

import { describe, it, expect } from 'vitest';
import { atob, btoa } from 'node:buffer';
import { DatabaseSync } from 'node:sqlite';
import { readFileSync } from 'node:fs';

import worker, { extractPaymentId, mintKeyFor, pickRecoverable, verifySignature } from './worker.mjs';
import { verifyLicenseKey } from '../../src/core/license/license.ts';

globalThis.atob = atob;
globalThis.btoa = btoa;
// licenseStore toca localStorage na importação; o teste não persiste nada.
globalThis.localStorage = {
  getItem: () => null,
  setItem: () => {},
  removeItem: () => {},
};

const EC_PARAMS = { name: 'ECDSA', namedCurve: 'P-256' };
const enc = new TextEncoder();

async function genPair() {
  const pair = await crypto.subtle.generateKey(EC_PARAMS, true, ['sign', 'verify']);
  const spki = await crypto.subtle.exportKey('spki', pair.publicKey);
  const jwk = await crypto.subtle.exportKey('jwk', pair.privateKey);
  const spkiB64 = btoa(String.fromCharCode(...new Uint8Array(spki)));
  return { env: { LICENSE_PRIVATE_JWK: JSON.stringify(jwk) }, spkiB64 };
}

async function call(path, init, env) {
  return worker.fetch(new Request(`https://lic.example${path}`, init), env || {}, { waitUntil() {} });
}

describe('emissão de chave LF1 (round-trip com o verificador do app)', () => {
  it('chave mintada no Worker valida no cliente e carrega nome/duração', async () => {
    const { env, spkiB64 } = await genPair();
    const key = await mintKeyFor(env, 'Maria Souza', 30);
    expect(key).toMatch(/^LF1(-[0-9A-Z]{4})+$/);
    const chk = await verifyLicenseKey(key, spkiB64);
    expect(chk.valid).toBe(true);
    expect(chk.name).toBe('Maria Souza');
    expect(chk.plan).toBe('PRO');
    const days = (chk.expiresAt * 1000 - Date.now()) / 86400_000;
    expect(days).toBeGreaterThan(29.5);
    expect(days).toBeLessThan(30.5);
  });

  it('chave mintada com outra privada não valida na pública do comprador', async () => {
    const a = await genPair();
    const b = await genPair();
    const key = await mintKeyFor(a.env, 'Falsificador', 30);
    const chk = await verifyLicenseKey(key, b.spkiB64);
    expect(chk.valid).toBe(false);
    expect(chk.error).toBe('signature');
  });

  it('adulterar um caractere da chave derruba a assinatura', async () => {
    const { env, spkiB64 } = await genPair();
    const key = await mintKeyFor(env, 'João', 7);
    const i = key.length - 3;
    const tampered = key.slice(0, i) + (key[i] === 'A' ? 'B' : 'A') + key.slice(i + 1);
    const chk = await verifyLicenseKey(tampered, spkiB64);
    expect(chk.valid).toBe(false);
    expect(['signature', 'format']).toContain(chk.error);
  });

  it('dias negativos gera chave já expirada (recusada como expired)', async () => {
    const { env, spkiB64 } = await genPair();
    const key = await mintKeyFor(env, 'Expirada', -2);
    const chk = await verifyLicenseKey(key, spkiB64);
    expect(chk.valid).toBe(false);
    expect(chk.error).toBe('expired');
  });

  it('nome UTF-8 é truncado em 24 bytes sem quebrar caractere', async () => {
    const { env, spkiB64 } = await genPair();
    const key = await mintKeyFor(env, 'aéü😀'.repeat(10), 1);
    const chk = await verifyLicenseKey(key, spkiB64);
    expect(chk.valid).toBe(true);
    expect(enc.encode(chk.name).length).toBeLessThanOrEqual(24);
  });

  it('sem LICENSE_PRIVATE_JWK o mint falha em vez de emitir chave quebrada', async () => {
    await expect(mintKeyFor({}, 'Sem chave', 30)).rejects.toThrow(/LICENSE_PRIVATE_JWK/);
  });
});

const secret = 'wh-secret';
const sign = async (dataId, requestId, tsSec, sk = secret) => {
  const manifest = `id:${dataId};request-id:${requestId};ts:${tsSec};`;
  const key = await crypto.subtle.importKey('raw', enc.encode(sk), { name: 'HMAC', hash: 'SHA-256' }, false, [
    'sign',
  ]);
  const sig = await crypto.subtle.sign('HMAC', key, enc.encode(manifest));
  const hexStr = [...new Uint8Array(sig)].map((b) => b.toString(16).padStart(2, '0')).join('');
  return `ts=${tsSec},v1=${hexStr}`;
};

describe('webhook: verifySignature (HMAC-SHA256, ts ±5min)', () => {
  it('aceita assinatura fresca e rejeita adulterações', async () => {
    const nowMs = Date.now();
    const ts = Math.floor(nowMs / 1000);
    const good = await sign('12345', 'req-1', ts);
    const base = { secret, signatureHeader: good, requestId: 'req-1', dataId: '12345', nowMs };
    expect(await verifySignature(base)).toBe(true);
    expect(await verifySignature({ ...base, dataId: '99999' })).toBe(false);
    expect(await verifySignature({ ...base, secret: 'outra' })).toBe(false);
    expect(await verifySignature({ ...base, signatureHeader: good.replace('v1=', 'v1=0') })).toBe(false);
    expect(await verifySignature({ ...base, signatureHeader: '' })).toBe(false);
    expect(await verifySignature({ ...base, signatureHeader: 'ts=abc,v1=deadbeef' })).toBe(false);
    expect(await verifySignature({ ...base, signatureHeader: `ts=${ts}` })).toBe(false);
  });

  it('rejeita ts fora da janela de ±5 minutos', async () => {
    const stale = await sign('7', 'r', Math.floor(Date.now() / 1000) - 360);
    expect(await verifySignature({ secret, signatureHeader: stale, requestId: 'r', dataId: '7' })).toBe(false);
    const future = await sign('7', 'r', Math.floor(Date.now() / 1000) + 360);
    expect(await verifySignature({ secret, signatureHeader: future, requestId: 'r', dataId: '7' })).toBe(false);
  });
});

describe('webhook: extractPaymentId', () => {
  it('lê corpo JSON v2 e querystring legada', () => {
    expect(extractPaymentId({ type: 'payment', data: { id: 42 } }, new URLSearchParams())).toBe('42');
    expect(extractPaymentId(null, new URLSearchParams('topic=payment&id=99'))).toBe('99');
    expect(extractPaymentId(null, new URLSearchParams('type=payment&data.id=77'))).toBe('77');
    expect(extractPaymentId(null, new URLSearchParams('id=5'))).toBe('5');
    expect(extractPaymentId({ type: 'merchant_order', data: { id: 1 } }, new URLSearchParams())).toBe(null);
    expect(extractPaymentId(null, new URLSearchParams('topic=order&id=5'))).toBe(null);
  });
});

describe('rotas de entrada', () => {
  it('GET /api/health responde ok com CORS', async () => {
    const res = await call('/api/health');
    expect(res.status).toBe(200);
    expect(await res.json()).toEqual({ ok: true });
    expect(res.headers.get('access-control-allow-origin')).toBe('*');
  });

  it('OPTIONS preflight devolve 204', async () => {
    const res = await call('/api/health', { method: 'OPTIONS' });
    expect(res.status).toBe(204);
  });

  it('rota desconhecida devolve 404', async () => {
    const res = await call('/api/nada');
    expect(res.status).toBe(404);
  });

  it('/admin libera o script inline por nonce (CSP não bloqueia o painel)', async () => {
    const res = await call('/admin');
    expect(res.status).toBe(200);
    const csp = res.headers.get('content-security-policy') || '';
    const nonce = csp.match(/script-src 'nonce-([0-9a-f]+)'/)?.[1];
    expect(nonce).toBeTruthy();
    const html = await res.text();
    expect(html).toContain(`<script nonce="${nonce}">`);
    expect(html).not.toContain('__CSP_NONCE__');
    expect(html).not.toMatch(/\sonclick=/i);
    const res2 = await call('/admin');
    expect(res2.headers.get('content-security-policy')).not.toBe(csp);
  });

  it('POST /api/checkout valida entrada antes de chamar MP ou D1', async () => {
    const post = (body, raw) =>
      call('/api/checkout', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: raw ?? JSON.stringify(body),
      });

    let res = await post(null, '{');
    expect(res.status).toBe(400);
    expect((await res.json()).error).toBe('bad-json');

    res = await post({ email: 'sem-arroba', contact: 'x' });
    expect(res.status).toBe(400);
    expect((await res.json()).error).toBe('bad-contact');

    res = await post({ email: 'a@b.co', contact: 'x'.repeat(60) });
    expect(res.status).toBe(400);
    expect((await res.json()).error).toBe('contact-too-long');

    res = await post({ email: 'a@b.co', contact: 'ok', plan: 'inexistente' });
    expect(res.status).toBe(400);
    expect((await res.json()).error).toBe('bad-plan');
  });

  it('checkout recusa contato que não cabe nos 24 bytes do nome da chave', async () => {
    const res = await call('/api/checkout', {
      method: 'POST',
      headers: { 'content-type': 'application/json' },
      body: JSON.stringify({ email: 'x@y.zw', contact: '😀'.repeat(10) }),
    });
    expect(res.status).toBe(400);
    expect((await res.json()).error).toBe('contact-too-long');
  });

  it('checkout não cobra de novo quando um anual vigente existe por trás de um semanal vencido', async () => {
    const anual = purchase({ days: 365, paidDaysAgo: 200, key: 'LF1-ANUAL-ANUAL' });
    const semanalVencido = purchase({ days: 7, paidDaysAgo: 8, key: 'LF1-SEMANAL-SEM' });
    const log = [];
    const env = recoverEnv([semanalVencido, anual], log, {
      BREVO_API_KEY: 'brevo-test',
      SMTP_FROM: 'no-reply@linkfetcher.app',
    });
    let mpCalled = false;
    const sent = [];
    const realFetch = globalThis.fetch;
    globalThis.fetch = async (url, init) => {
      if (String(url).includes('api.brevo.com')) {
        sent.push(JSON.parse(init.body));
        return new Response(JSON.stringify({ messageId: '1' }), { status: 200 });
      }
      if (String(url).includes('mercadopago')) {
        mpCalled = true;
        throw new Error('não deveria criar Pix');
      }
      return realFetch(url, init);
    };
    try {
      const res = await call('/api/checkout', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ email: 'comprador@ex.com', contact: 'comprador@ex.com', plan: 'mensal' }),
      }, env);
      expect(res.status).toBe(409);
      expect((await res.json()).error).toBe('already-paid');
      expect(mpCalled).toBe(false);
      expect(sent).toHaveLength(1);
      expect(sent[0].textContent).toContain('LF1-ANUAL-ANUAL');
    } finally {
      globalThis.fetch = realFetch;
    }
  });

  it('checkout descreve no Pix o plano escolhido, não sempre mensal', async () => {
    let mpBody = null;
    const realFetch = globalThis.fetch;
    globalThis.fetch = async (url, init) => {
      if (String(url).includes('mercadopago')) {
        mpBody = JSON.parse(init.body);
        return new Response(JSON.stringify({
          id: 'mp-1',
          point_of_interaction: { transaction_data: { qr_code: 'pix', qr_code_base64: 'img' } },
        }), { status: 201, headers: { 'content-type': 'application/json' } });
      }
      return realFetch(url, init);
    };
    try {
      const res = await call('/api/checkout', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ email: 'comprador@ex.com', contact: 'comprador@ex.com', plan: 'anual' }),
      }, { MP_ACCESS_TOKEN: 'mp-test', DB: fakeD1([], []) });
      expect(res.status).toBe(201);
      expect(mpBody.description).toBe('LinkFetcher PRO 1 ano');
    } finally {
      globalThis.fetch = realFetch;
    }
  });

  it('broadcast busca o próximo lote de quem ainda não recebeu a tag', async () => {
    const env = {
      ADMIN_PASSWORD: 'admin-secret',
      BREVO_API_KEY: 'brevo-key',
      SMTP_FROM: 'from@example.com',
      DB: {
        prepare(sql) {
          const q = sql.replace(/\s+/g, ' ').trim();
          const stmt = {
            bind(...args) {
              return {
                ...stmt,
                first: async () => (q.includes('SELECT 1 AS x FROM broadcast_sends') ? null : null),
                all: async () => {
                  if (q.includes('FROM checkouts') && q.includes('NOT EXISTS')) {
                    return { results: [{ email: 'novo@example.com' }] };
                  }
                  return { results: [] };
                },
                run: async () => ({}),
              };
            },
            first: async () => null,
            all: async () => ({ results: [] }),
            run: async () => ({}),
          };
          return stmt;
        },
      },
    };
    const sentTo = [];
    const realFetch = globalThis.fetch;
    globalThis.fetch = async (url, init) => {
      if (String(url).includes('api.brevo.com')) {
        sentTo.push(JSON.parse(init.body).to[0].email);
        return new Response('{}', { status: 201 });
      }
      return realFetch(url, init);
    };
    try {
      const res = await call('/api/admin/broadcast', {
        method: 'POST',
        headers: { 'content-type': 'application/json', 'x-admin-key': 'admin-secret' },
        body: JSON.stringify({ tag: 'v9.9.9', subject: 'Novo', message: 'Teste' }),
      }, env);
      expect(res.status).toBe(200);
      expect(await res.json()).toMatchObject({ status: 'done', sent: 1, failed: 0 });
      expect(sentTo).toEqual(['novo@example.com']);
    } finally {
      globalThis.fetch = realFetch;
    }
  });
});

// --- reenvio de chave (/api/recover) ---
// Regra do produto: nunca reenviar chave vencida nem de plano antigo, sempre
// para o e-mail da compra e sem oráculo de quem pagou (a resposta é a mesma
// em todos os casos).

const DAY = 86_400_000;
// As datas são relativas ao relógio de verdade: a rota chama Date.now() por
// dentro, e "pago há N dias" precisa significar a mesma coisa nos dois lados.
const NOW = Date.now();

function purchase({ email = 'comprador@ex.com', days = 30, paidDaysAgo = 1, status = 'paid', key = 'LF1-AAAA-AAAA' } = {}) {
  const at = new Date(NOW - paidDaysAgo * DAY).toISOString();
  return {
    checkout_id: `ck_${email}_${paidDaysAgo}`,
    email,
    contact: email,
    plan: 'mensal',
    price: 9.99,
    days,
    status,
    license_key: key,
    paid_at: at,
    created_at: at,
  };
}

describe('pickRecoverable (qual compra o reenvio pode usar)', () => {
  it('ignora linha sem linha alguma e chave vencida', () => {
    expect(pickRecoverable([], NOW)).toBe(null);
    expect(pickRecoverable(null, NOW)).toBe(null);
    // paga há 30 dias com 7 de validade → morta há semanas.
    expect(pickRecoverable([purchase({ days: 7, paidDaysAgo: 30 })], NOW)).toBe(null);
    // vence exatamente agora: não é mais válida.
    expect(pickRecoverable([purchase({ days: 10, paidDaysAgo: 10 })], NOW)).toBe(null);
  });

  it('não deixa o plano antigo expirado ganhar do plano vigente', () => {
    const anual = purchase({ days: 365, paidDaysAgo: 200 });
    const semanalVencido = purchase({ days: 7, paidDaysAgo: 8 });
    // A mais recente em paid_at é a vencida — a vigente tem que vencer.
    expect(pickRecoverable([semanalVencido, anual], NOW)).toBe(anual);
  });

  it('entre vigentes, pega a paga mais recente', () => {
    const velha = purchase({ days: 30, paidDaysAgo: 5, key: 'LF1-VELHA-VELHA' });
    const nova = purchase({ days: 30, paidDaysAgo: 1, key: 'LF1-NOVA-NOVA' });
    expect(pickRecoverable([velha, nova], NOW)).toBe(nova);
    expect(pickRecoverable([nova, velha], NOW)).toBe(nova);
  });

  it('trata days longos como vitalícia e descarta o que não é entrega', () => {
    expect(pickRecoverable([purchase({ days: 3650, paidDaysAgo: 900 })], NOW)).not.toBe(null);
    const rows = [
      purchase({ status: 'pending' }),
      purchase({ key: null }),
      purchase({ email: 'sem-arroba' }),
      purchase({ paidDaysAgo: 1 }),
    ];
    expect(pickRecoverable(rows, NOW)).toBe(rows[3]);
  });
});

function fakeD1(rows, log) {
  return {
    prepare(sql) {
      return {
        bind(...args) {
          return {
            first: async () => null,
            all: async () => ({ results: /FROM checkouts/.test(sql) ? rows : [] }),
            run: async () => {
              log.push({ sql: sql.replace(/\s+/g, ' ').trim().slice(0, 40), args });
              return {};
            },
          };
        },
      };
    },
  };
}

async function withBrevo(fn) {
  const real = globalThis.fetch;
  const sent = [];
  globalThis.fetch = async (url, init) => {
    if (String(url).includes('api.brevo.com')) {
      sent.push(JSON.parse(init.body));
      return new Response(JSON.stringify({ messageId: '1' }), { status: 200 });
    }
    return real(url, init);
  };
  try {
    return await fn(sent);
  } finally {
    globalThis.fetch = real;
  }
}

function recoverEnv(rows, log, extra = {}) {
  return {
    DB: fakeD1(rows, log),
    BREVO_API_KEY: 'brevo-test',
    SMTP_FROM: 'no-reply@linkfetcher.app',
    ...extra,
  };
}

describe('GET /api/recover', () => {
  it('reenvia para o e-mail da compra, nunca devolve a chave e usa replyTo do suporte', async () => {
    const c = purchase({ email: 'comprador@ex.com' });
    const log = [];
    await withBrevo(async (sent) => {
      const res = await call('/api/recover?contact=COMPRADOR@ex.com', undefined, recoverEnv([c], log, { SUPPORT_EMAIL: 'suporte@linkfetcher.app' }));
      expect(res.status).toBe(200);
      const body = await res.text();
      expect(JSON.parse(body)).toEqual({ status: 'sent' });
      expect(body).not.toContain('LF1');
      expect(sent).toHaveLength(1);
      expect(sent[0].to).toEqual([{ email: 'comprador@ex.com' }]);
      expect(sent[0].replyTo).toEqual({ email: 'suporte@linkfetcher.app', name: 'Suporte LinkFetcher' });
      expect(sent[0].textContent).toContain('Sua chave PRO');
    });
  });

  it('sem SUPPORT_EMAIL não promete resposta que não acontece', async () => {
    const log = [];
    await withBrevo(async (sent) => {
      await call('/api/recover?contact=comprador@ex.com', undefined, recoverEnv([purchase()], log));
      expect(sent[0].replyTo).toBeUndefined();
      expect(sent[0].textContent).not.toContain('responda por aqui');
      expect(sent[0].htmlContent).not.toContain('responda se precisar de ajuda');
    });
  });

  it('chave vencida: nada sai, resposta idêntica (sem oráculo)', async () => {
    const log = [];
    await withBrevo(async (sent) => {
      const res = await call('/api/recover?contact=comprador@ex.com', undefined, recoverEnv([purchase({ days: 7, paidDaysAgo: 40 })], log));
      expect(res.status).toBe(200);
      expect(await res.json()).toEqual({ status: 'sent' });
      expect(sent).toHaveLength(0);
      expect(log.filter((l) => /INSERT INTO checkouts/.test(l.sql))).toHaveLength(0);
    });
  });

  it('quem nunca comprou recebe exatamente a mesma resposta', async () => {
    const log = [];
    await withBrevo(async (sent) => {
      const valido = await call('/api/recover?contact=comprador@ex.com', undefined, recoverEnv([purchase()], log));
      const desconhecido = await call('/api/recover?contact=ninguem@ex.com', undefined, recoverEnv([], log));
      expect(await valido.json()).toEqual(await desconhecido.json());
      expect(sent).toHaveLength(1);
    });
  });

  it('exige e-mail: contato solto (apelido da compra) não dispara nada', async () => {
    const res = await call('/api/recover?contact=joaozinho', undefined, recoverEnv([purchase()], []));
    expect(res.status).toBe(400);
    expect((await res.json()).error).toBe('bad-contact');
  });

  it('release=1 limpa os aparelhos só quando há chave vigente para reenviar', async () => {
    const deletes = (log) => log.filter((l) => /DELETE FROM device_slots/.test(l.sql)).length;
    const logVazio = [];
    await withBrevo(async () => {
      const res = await call('/api/recover?contact=comprador@ex.com&release=1', undefined, recoverEnv([], logVazio));
      expect(await res.json()).toEqual({ status: 'sent' });
      expect(deletes(logVazio)).toBe(0);
    });
    const logOk = [];
    await withBrevo(async () => {
      const res = await call('/api/recover?contact=comprador@ex.com&release=1', undefined, recoverEnv([purchase()], logOk));
      expect(res.status).toBe(200);
      expect(deletes(logOk)).toBe(1);
    });
  });
});

// Mesma SQL do D1, com SQLite em memória. A rede inteira é simulada.
async function withSale(test) {
  const db = new DatabaseSync(':memory:');
  db.exec(readFileSync(new URL('./schema.sql', import.meta.url), 'utf8'));
  const { env, spkiB64 } = await genPair();
  Object.assign(env, {
    MP_ACCESS_TOKEN: 'fake-mp', MP_WEBHOOK_SECRET: secret, BREVO_API_KEY: 'fake-brevo',
    SMTP_FROM: 'teste@example.com',
    DB: {
      prepare(sql) {
        const stmt = db.prepare(sql);
        return { bind: (...args) => ({
          first: async () => stmt.get(...args) ?? null,
          all: async () => ({ results: stmt.all(...args) }),
          run: async () => ({ meta: stmt.run(...args) }),
        }) };
      },
    },
  });
  const buyer = 'buyer@example.com';
  const row = () => db.prepare('SELECT * FROM checkouts').get();
  const mail = [];
  const payment = { status: 'approved', currency_id: 'BRL' };
  const mock = { payment: async () => payment, send: async () => 201 };
  const realFetch = globalThis.fetch;
  globalThis.fetch = async (url, init) => {
    if (url === 'https://api.mercadopago.com/v1/payments') {
      const body = JSON.parse(init.body);
      payment.external_reference = body.external_reference;
      payment.transaction_amount = body.transaction_amount;
      return Response.json({ id: 123 }, { status: 201 });
    }
    if (url === 'https://api.mercadopago.com/v1/payments/123') return Response.json(await mock.payment());
    if (url === 'https://api.brevo.com/v3/smtp/email') {
      mail.push({ persisted: row().license_key, body: JSON.parse(init.body) });
      return Response.json({}, { status: await mock.send() });
    }
    throw new Error('URL inesperada no teste');
  };
  try {
    const headers = { 'cf-connecting-ip': '192.0.2.22', 'content-type': 'application/json' };
    const created = await call('/api/checkout', {
      method: 'POST', headers, body: JSON.stringify({ email: buyer }),
    }, env);
    expect(created.status).toBe(201);
    const { checkoutId } = await created.json();
    db.exec('UPDATE checkouts SET last_check = 0');
    const poll = async () => (await call(`/api/key/${checkoutId}?contact=${buyer}&device=demo`, { headers }, env)).json();
    const recover = async () => (await call(`/api/recover?contact=${buyer}`, { headers }, env)).json();
    const webhook = async () => {
      const signature = await sign('123', 'request', Math.floor(Date.now() / 1000));
      const tasks = [];
      const res = await worker.fetch(new Request('https://lic.example/api/webhook/mercadopago?id=123', {
        method: 'POST', headers: { 'x-signature': signature, 'x-request-id': 'request' },
      }), env, { waitUntil: (task) => tasks.push(task) });
      expect(res.status).toBe(200);
      await Promise.all(tasks);
    };
    await test({ db, row, mail, payment, mock, poll, recover, webhook, spkiB64 });
  } finally {
    globalThis.fetch = realFetch;
    db.close();
  }
}

describe('confirmação de venda no SQLite', () => {
  it('webhook e dois polls pendentes entregam somente a chave gravada, com um envio', () =>
    withSale(async ({ db, row, mail, payment, mock, poll, webhook, spkiB64 }) => {
      // Todos leem pending antes da primeira confirmação. Bloqueia o Brevo
      // para que outro poll veja uma entrega ainda sem confirmação.
      const payments = Promise.withResolvers();
      const sending = Promise.withResolvers();
      const release = Promise.withResolvers();
      let count = 0;
      mock.payment = async () => {
        if (++count === 3) payments.resolve();
        await payments.promise;
        return payment;
      };
      mock.send = async () => { sending.resolve(); await release.promise; return 201; };
      const all = Promise.all([webhook(), poll(), poll()]);
      await sending.promise;
      const during = await poll();
      release.resolve();
      const [, first, second] = await all;
      await webhook();
      const key = row().license_key;
      expect((await verifyLicenseKey(key, spkiB64)).valid).toBe(true);
      expect(during).toEqual({ status: 'paid', key, emailSent: false });
      expect([first.key, second.key]).toEqual([key, key]);
      expect(await poll()).toEqual({ status: 'paid', key, emailSent: true });
      expect(db.prepare('SELECT license_key FROM device_slots').all()).toEqual([{ license_key: key }]);
      expect(mail).toHaveLength(1);
      expect(mail[0].persisted).toBe(key);
      expect(mail[0].body.textContent).toContain(key);
    }));

  it('reaproveita a chave após falha, recupera reserva abandonada e preserva reenvio manual', () =>
    withSale(async ({ db, row, mail, mock, poll, recover }) => {
      mock.send = async () => 503;
      const first = await poll();
      expect(first).toEqual({ status: 'paid', key: row().license_key, emailSent: false });
      expect(row().last_check).toBe(0);
      expect(mail).toHaveLength(1);
      db.prepare('UPDATE checkouts SET last_check = ?').run(Date.now());
      expect(await poll()).toEqual(first);
      expect(mail).toHaveLength(1);
      db.prepare('UPDATE checkouts SET last_check = ?').run(Date.now() - 61_000);
      mock.send = async () => 201;
      expect(await poll()).toEqual({ ...first, emailSent: true });
      expect(await recover()).toEqual({ status: 'sent' });
      mock.send = async () => 503;
      expect(await recover()).toEqual({ status: 'sent' });
      expect((await poll()).emailSent).toBe(true);
      expect(mail).toHaveLength(4);
      for (const m of mail) expect(m.body.textContent).toContain(first.key);
    }));

  it('resposta pending atrasada não desfaz pagamento nem entrega já confirmados', () =>
    withSale(async ({ row, mail, payment, mock, poll, webhook }) => {
      const started = Promise.withResolvers();
      const release = Promise.withResolvers();
      mock.payment = async () => {
        started.resolve();
        await release.promise;
        return { status: 'pending' };
      };
      const late = poll();
      await started.promise;
      mock.payment = async () => payment;
      await webhook();
      const paid = row();
      release.resolve();
      expect(await late).toEqual({ status: 'paid', key: paid.license_key, emailSent: true });
      expect(row()).toEqual(paid);
      expect(mail).toHaveLength(1);
    }));

  it('recusa pagamento aprovado sem external_reference correspondente', () =>
    withSale(async ({ row, mail, payment, mock, poll }) => {
      mock.payment = async () => ({ ...payment, external_reference: undefined });
      expect(await poll()).toEqual({ status: 'amount_mismatch' });
      expect(row().status).toBe('amount_mismatch');
      expect(row().license_key).toBeNull();
      expect(mail).toHaveLength(0);
    }));
});
