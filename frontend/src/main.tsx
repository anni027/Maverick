// Maverick frontend entry point
import React from 'react';
import ReactDOM from 'react-dom/client';
// Typography uses the native system stack (SF Pro on macOS, Segoe UI on
// Windows) so the UI matches platform rendering like ChatGPT/Linear. No web
// fonts are bundled or downloaded.
import App from './App';
import { ThemeProvider } from './hooks/useTheme';
import './index.css';

ReactDOM.createRoot(document.getElementById('root')!).render(
  <React.StrictMode>
    <ThemeProvider>
      <App />
    </ThemeProvider>
  </React.StrictMode>
);