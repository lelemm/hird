// The wrapper rejects public-key requests before Chromium waits for a device.
// The virtual authenticator environment is the browser-side guard for code
// that already captured the native methods or bypasses this page-world shim.
export const PASSKEY_NOTICE = "This page asked for a passkey or security key; HIRD cannot show that prompt here. Use another sign-in method, or sign in on the machine itself.";

export const PASSKEY_BINDING = "__hirdPasskeyBlocked";
export const PASSKEY_CONTROL = "__hirdPasskeyControl";
export const PASSKEY_LEASE_MS = 10_000;

export function passkeyScript(report: string, leaseMs: number): string {
  return `(() => {
  const key = ${JSON.stringify(PASSKEY_CONTROL)};
  const previous = globalThis[key];
  if (typeof previous === 'function') { previous(true); return; }
  const ctor = Object.getOwnPropertyDescriptor(globalThis, 'PublicKeyCredential');
  const proto = globalThis.CredentialsContainer?.prototype;
  if (!proto || !ctor) return;
  const notify = ${report};
  const now = performance.now.bind(performance);
  const leaseMs = ${leaseMs};
  let expires = Infinity;
  let timer;
  let blocked = false;
  const saved = [];
  const patch = (object, name, descriptor) => {
    saved.push([object, name, Object.getOwnPropertyDescriptor(object, name), descriptor]);
    Object.defineProperty(object, name, descriptor);
  };
  const restore = () => {
    expires = -Infinity;
    clearTimeout(timer);
    for (const [object, name, original, replacement] of saved) {
      const current = Object.getOwnPropertyDescriptor(object, name);
      if (current && (replacement.get ? current.get === replacement.get : current.value === replacement.value)) {
        Object.defineProperty(object, name, original);
      }
    }
    if (globalThis[key] === control) delete globalThis[key];
  };
  const control = active => {
    if (!active) { restore(); return; }
    if (!leaseMs) return;
    expires = now() + leaseMs;
    clearTimeout(timer);
    timer = setTimeout(restore, leaseMs);
  };
  const active = () => now() < expires;
  const denied = DOMException;
  const reject = Promise.reject.bind(Promise);
  Object.defineProperty(globalThis, key, { configurable: true, value: control });
  patch(globalThis, 'PublicKeyCredential', {
    configurable: true, enumerable: ctor.enumerable, get: () => active() ? undefined : ctor.value,
  });
  for (const name of ['get', 'create']) {
    const descriptor = Object.getOwnPropertyDescriptor(proto, name);
    const original = descriptor.value;
    patch(proto, name, {
      ...descriptor,
      value(options) {
        if (!active() || options?.publicKey == null) return Reflect.apply(original, this, arguments);
        if (!blocked) {
          blocked = true;
          try { notify(); } catch {}
        }
        return reject(new denied('Passkeys are unavailable in this view.', 'NotAllowedError'));
      },
    });
  }
  control(true);
})()`;
}

export const browserPasskeyScript = passkeyScript(
  `globalThis[${JSON.stringify(PASSKEY_BINDING)}]?.bind(globalThis, '') ?? (() => {})`,
  PASSKEY_LEASE_MS,
);
