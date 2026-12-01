// Set the theme before the first paint; the console's CSP allows local scripts.
try {
  const preference = localStorage.getItem('infra-theme');
  document.documentElement.dataset.themePreference = preference === 'dark' || preference === 'light' ? preference : 'system';
} catch {
  document.documentElement.dataset.themePreference = 'system';
}
const theme = document.documentElement.dataset.themePreference === 'system'
  ? (matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light')
  : document.documentElement.dataset.themePreference;
document.documentElement.dataset.theme = theme;
document.querySelector('meta[name="theme-color"]').content = theme === 'dark' ? '#000000' : '#ffffff';
