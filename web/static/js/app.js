// Minimal progressive enhancements for the Lithium dashboard.
// No framework, no build step.
(function () {
  'use strict';

  function initTheme() {
    var root = document.documentElement;
    var stored = null;
    try { stored = window.localStorage.getItem('lithium-theme'); } catch (e) {}
    if (stored === 'light' || stored === 'dark') {
      root.setAttribute('data-theme', stored);
    }
    var buttons = document.querySelectorAll('[data-theme-toggle]');
    buttons.forEach(function (button) {
      button.textContent = currentTheme(root) === 'dark' ? 'Light mode' : 'Dark mode';
      button.addEventListener('click', function () {
        var next = currentTheme(root) === 'dark' ? 'light' : 'dark';
        root.setAttribute('data-theme', next);
        try { window.localStorage.setItem('lithium-theme', next); } catch (e) {}
        buttons.forEach(function (b) {
          b.textContent = next === 'dark' ? 'Light mode' : 'Dark mode';
        });
      });
    });
  }

  function currentTheme(root) {
    var attr = root.getAttribute('data-theme');
    if (attr === 'light' || attr === 'dark') return attr;
    if (window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches) {
      return 'light';
    }
    return 'dark';
  }

  function initConfirm() {
    document.querySelectorAll('form[data-confirm]').forEach(function (form) {
      form.addEventListener('submit', function (event) {
        var message = form.getAttribute('data-confirm') || 'Are you sure?';
        if (!window.confirm(message)) {
          event.preventDefault();
        }
      });
    });
  }

  function initCopy() {
    document.querySelectorAll('[data-copy]').forEach(function (button) {
      button.addEventListener('click', function () {
        var value = button.getAttribute('data-copy') || '';
        if (!navigator.clipboard) return;
        navigator.clipboard.writeText(value).then(function () {
          var previous = button.textContent;
          button.textContent = 'Copied';
          window.setTimeout(function () { button.textContent = previous; }, 1200);
        });
      });
    });
  }

  function highlightLogLine(line) {
    var span = document.createElement('span');
    if (line.indexOf('[ERROR]') !== -1) span.className = 'err';
    else if (line.indexOf('[WARN]') !== -1) span.className = 'warn';
    else if (line.indexOf('[STATE]') !== -1) span.className = 'state';
    span.textContent = line + '\n';
    return span;
  }

  function initLogStreams() {
    document.querySelectorAll('pre[data-log-stream]').forEach(function (pre) {
      var url = pre.getAttribute('data-log-stream');
      if (!url || !window.EventSource) return;
      var active = pre.getAttribute('data-log-active') === 'true';
      // Replace the initial pre content with highlighted lines.
      var initial = pre.textContent || '';
      pre.textContent = '';
      initial.split('\n').forEach(function (line, index, lines) {
        if (index === lines.length - 1 && line === '') return;
        pre.appendChild(highlightLogLine(line));
      });
      pre.scrollTop = pre.scrollHeight;
      if (!active && pre.getAttribute('data-log-live') !== 'true') return;
      var source = new EventSource(url);
      source.onmessage = function (event) {
        if (!event.data) return;
        event.data.split('\n').forEach(function (line) {
          if (line !== '') pre.appendChild(highlightLogLine(line));
        });
        pre.scrollTop = pre.scrollHeight;
      };
      source.addEventListener('end', function () {
        source.close();
        pre.scrollTop = pre.scrollHeight;
      });
      source.onerror = function () {
        source.close();
      };
      window.addEventListener('beforeunload', function () { source.close(); });
    });
  }

  function initAutoRefresh() {
    var nodes = document.querySelectorAll('[data-refresh-seconds]');
    nodes.forEach(function (node) {
      var seconds = parseInt(node.getAttribute('data-refresh-seconds'), 10);
      if (!seconds || seconds < 2) return;
      window.setTimeout(function () { window.location.reload(); }, seconds * 1000);
    });
  }

  document.addEventListener('DOMContentLoaded', function () {
    initTheme();
    initConfirm();
    initCopy();
    initLogStreams();
    initAutoRefresh();
  });
})();
