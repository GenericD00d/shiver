import { useCallback, useState } from 'react';

import './ui.css';

type Asked = { code: string; saved: () => void };

const RecoveryCode = ({ code, saved }: Asked) => {
  const [copied, setCopied] = useState(false);

  const handleCopy = useCallback(async () => {
    try {
      await navigator.clipboard.writeText(code);
      setCopied(true);
    } catch {
      // no clipboard here: the code can still be selected, or written down
    }
  }, [code]);

  return (
    <div className="modal-backdrop over-all">
      <div className="card" role="alertdialog" aria-label="Save your recovery code">
        <h1>Save your recovery code</h1>
        <p className="hint">
          The server made you a new account. If you forget its password, this code lets you set a new one. It is only
          shown once and Shiver does not keep it, so put it somewhere safe.
        </p>

        <code className="recovery-code">{code}</code>

        <div className="actions">
          {/* focused, so a screen reader announces the dialog and a held Enter cannot put it away */}
          <button type="button" className="ghost" onClick={() => void handleCopy()} autoFocus>
            {copied ? 'Copied' : 'Copy'}
          </button>
          <button type="button" className="primary" onClick={saved}>
            I&apos;ve saved it
          </button>
        </div>
      </div>
    </div>
  );
};

/**
 * Shows a new account's recovery code, over everything else. `showCode` is awaited before moving on
 * from the sign-in that answered it, and returns at once when there was none.
 */
export const useRecoveryCode = () => {
  const [asked, setAsked] = useState<Asked | null>(null);

  const showCode = useCallback(
    (code: string | null | undefined) =>
      new Promise<void>((resolve) => {
        if (!code) {
          resolve();

          return;
        }

        setAsked({
          code,
          saved: () => {
            setAsked(null);
            resolve();
          }
        });
      }),
    []
  );

  return { showCode, recoveryCode: asked ? <RecoveryCode {...asked} /> : null };
};
