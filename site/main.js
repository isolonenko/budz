// Points the hero download button at the visitor's OS.
// Without JS, or on an unrecognised OS (phones, tablets, ChromeOS...), the button
// keeps linking to #download, which lists every platform.
(function () {
  'use strict';

  var TARGETS = {
    macos: { os: 'macOS', href: '/download/macos' },
    windows: { os: 'Windows', href: '/download/windows' },
    linux: { os: 'Linux', href: '/download/linux-appimage' }
  };

  function detect() {
    var nav = window.navigator || {};
    var ua = nav.userAgent || '';
    var platform = (nav.userAgentData && nav.userAgentData.platform) || nav.platform || '';
    var hint = platform + ' ' + ua;

    if (/Android|iPhone|iPad|iPod|CrOS/i.test(hint)) return null;
    if (/Win/i.test(platform) || /Windows/i.test(ua)) return 'windows';
    if (/Mac/i.test(hint)) {
      // iPadOS reports itself as a Mac; a touch screen gives it away.
      if (nav.maxTouchPoints && nav.maxTouchPoints > 1) return null;
      return 'macos';
    }
    if (/Linux|X11/i.test(hint)) return 'linux';
    return null;
  }

  function init() {
    var key = detect();
    var link = document.getElementById('primary-download');
    var label = document.getElementById('primary-download-label');
    if (!key || !link || !label) return;
    link.href = TARGETS[key].href;
    label.textContent = 'Download for ' + TARGETS[key].os;
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
})();
