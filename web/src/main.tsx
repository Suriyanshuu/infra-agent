import { createRoot } from 'react-dom/client';
import '@fontsource/ibm-plex-mono/latin-400.css';
import './styles.css';
import './theme.css';
import App from './App';
document.documentElement.dataset.inputModality = 'keyboard';
document.addEventListener('pointerdown', () => { document.documentElement.dataset.inputModality = 'pointer'; }, true);
document.addEventListener('keydown', event => {
  if (!event.metaKey && !event.ctrlKey && !event.altKey) document.documentElement.dataset.inputModality = 'keyboard';
}, true);
createRoot(document.getElementById('root')!).render(<App/>);
