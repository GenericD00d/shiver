import { getCurrentWebview } from '@tauri-apps/api/webview';
import React from 'react';
import ReactDOM from 'react-dom/client';

import { App } from './App';
import { Bell } from './Bell';
import { FullscreenNotice } from './FullscreenNotice';
import { NotificationsPopup } from './NotificationsPopup';
// the look both clients share, first, so each app's own styles can build on it
import '../../shared/web/components/ui.css';
import './styles.css';

/** One bundle serves the shell, the bell, the feed and the fullscreen notice; the webview label picks which. */
const label = (() => {
  try {
    return getCurrentWebview().label;
  } catch {
    return new URLSearchParams(window.location.search).get('view') ?? 'shell';
  }
})();

const views: Record<string, () => React.ReactElement> = {
  overlay: Bell,
  popup: NotificationsPopup,
  'fullscreen-notice': FullscreenNotice
};

const View = views[label] ?? App;

// A link or file dropped where nothing takes it would navigate this webview to it, and nothing here
// takes drops: the rail's own drag is made of pointer events.
window.addEventListener('dragover', (event) => {
  event.preventDefault();

  if (event.dataTransfer) event.dataTransfer.dropEffect = 'none';
});
window.addEventListener('drop', (event) => event.preventDefault());

if (label === 'overlay' || label === 'fullscreen-notice') {
  // the bell and the fullscreen notice float over a server page; the popup is an opaque panel
  document.documentElement.classList.add('overlay-root');
}

ReactDOM.createRoot(document.getElementById('root') as HTMLElement).render(
  <React.StrictMode>
    <View />
  </React.StrictMode>
);
