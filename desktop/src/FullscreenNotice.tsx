/**
 * Shiver's notice over a fullscreen server page, in its own webview so the page can't draw over it.
 * It takes no commands: the origin comes in its URL, and React shows it as text.
 */
export const FullscreenNotice = () => {
  const origin = new URLSearchParams(window.location.search).get('origin') ?? '';
  let host = origin;

  try {
    host = new URL(origin).host;
  } catch {
    // shown as given
  }

  return (
    <div className="fullscreen-notice-root">
      <div className="fullscreen-notice" role="status">
        <strong>{host || 'This server'}</strong> is full screen. Press <kbd>Esc</kbd> to exit.
      </div>
    </div>
  );
};
