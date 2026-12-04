(function () {
  try {
    var q = new URLSearchParams(location.search);
    var theme = q.get('ui') || localStorage.getItem('bookshelf.uiTheme') || 'paper';
    var accent = q.get('accent') || localStorage.getItem('bookshelf.uiAccent') || 'bronze';
    if (!/^(paper|sand|gray|eye|night|black)$/.test(theme)) theme = 'paper';
    if (!/^(bronze|blue|green|purple|amber|rose)$/.test(accent)) accent = 'bronze';
    document.documentElement.dataset.uiTheme = theme;
    document.documentElement.dataset.accent = accent;
  } catch (e) {
    document.documentElement.dataset.uiTheme = 'paper';
    document.documentElement.dataset.accent = 'bronze';
  }
})();
