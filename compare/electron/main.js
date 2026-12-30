const { app, BrowserWindow } = require('electron');
app.whenReady().then(() => new BrowserWindow({ width: 420, height: 520 }).loadFile('index.html'));
app.on('window-all-closed', () => app.quit());
