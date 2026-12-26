// Progressive enhancements for the Lithium dashboard.
// No framework, no build step, no external dependencies.
(function () {
  'use strict';

  var root = document.documentElement;

  function store(key, value) {
    try { window.localStorage.setItem(key, value); } catch (e) {}
  }
  function load(key) {
    try { return window.localStorage.getItem(key); } catch (e) { return null; }
  }

  function currentTheme() {
    var attr = root.getAttribute('data-theme');
    if (attr === 'light' || attr === 'dark') return attr;
    if (window.matchMedia && window.matchMedia('(prefers-color-scheme: light)').matches) return 'light';
    return 'dark';
  }

  function applyTheme(theme) {
    root.setAttribute('data-theme', theme);
    document.querySelectorAll('[data-theme-toggle]').forEach(function (button) {
      button.setAttribute('aria-label', theme === 'dark' ? 'Switch to light theme' : 'Switch to dark theme');
      button.setAttribute('aria-pressed', theme === 'dark' ? 'true' : 'false');
      button.setAttribute('data-tip', theme === 'dark' ? 'Light theme' : 'Dark theme');
    });
  }

  function initTheme() {
    var stored = load('lithium-theme');
    if (stored === 'light' || stored === 'dark') root.setAttribute('data-theme', stored);
    applyTheme(currentTheme());
    document.querySelectorAll('[data-theme-toggle]').forEach(function (button) {
      button.addEventListener('click', function () {
        var next = currentTheme() === 'dark' ? 'light' : 'dark';
        applyTheme(next);
        store('lithium-theme', next);
      });
    });
  }

  function initSidebar() {
    var layout = document.querySelector('.layout');
    if (!layout) return;
    var sidebar = layout.querySelector('.sidebar');
    var toggle = layout.querySelector('[data-sidebar-collapse]');
    var menu = layout.querySelector('[data-nav-open]');
    var close = layout.querySelector('[data-nav-close]');
    var backdrop = layout.querySelector('.backdrop');
    var narrow = window.matchMedia('(max-width: 900px)');

    if (load('lithium-sidebar') === 'collapsed') layout.classList.add('sidebar-collapsed');
    function syncToggle() {
      if (!toggle) return;
      var collapsed = layout.classList.contains('sidebar-collapsed');
      toggle.setAttribute('aria-expanded', collapsed ? 'false' : 'true');
      toggle.setAttribute('aria-label', collapsed ? 'Expand sidebar' : 'Collapse sidebar');
      toggle.setAttribute('data-tip', collapsed ? 'Expand sidebar' : 'Collapse sidebar');
    }
    syncToggle();
    if (toggle) {
      toggle.addEventListener('click', function () {
        layout.classList.toggle('sidebar-collapsed');
        store('lithium-sidebar', layout.classList.contains('sidebar-collapsed') ? 'collapsed' : 'expanded');
        syncToggle();
      });
    }

    function openNav(open) {
      layout.classList.toggle('nav-open', open);
      if (backdrop) backdrop.classList.toggle('show', open);
      if (menu) menu.setAttribute('aria-expanded', open ? 'true' : 'false');
      if (sidebar) sidebar.setAttribute('aria-hidden', narrow.matches && !open ? 'true' : 'false');
    }
    if (menu) menu.addEventListener('click', function () { openNav(!layout.classList.contains('nav-open')); });
    if (backdrop) backdrop.addEventListener('click', function () { openNav(false); });
    if (close) close.addEventListener('click', function () { openNav(false); });
    document.addEventListener('keydown', function (event) {
      if (event.key === 'Escape' && layout.classList.contains('nav-open')) {
        openNav(false);
        if (menu) menu.focus();
      }
    });
    var onChange = function () { if (!narrow.matches) openNav(false); };
    if (narrow.addEventListener) narrow.addEventListener('change', onChange);
  }

  function initTableLabels() {
    document.querySelectorAll('.card table').forEach(function (table) {
      var headers = [];
      table.querySelectorAll('thead th').forEach(function (th) { headers.push(th.textContent.trim()); });
      if (!headers.length) return;
      table.querySelectorAll('tbody tr').forEach(function (row) {
        var cells = row.querySelectorAll('td');
        for (var i = 0; i < cells.length; i++) {
          var label = headers[i];
          if (label && !cells[i].hasAttribute('data-label')) cells[i].setAttribute('data-label', label);
        }
      });
    });
  }

  function initConfirm() {
    document.querySelectorAll('form[data-confirm]').forEach(function (form) {
      form.addEventListener('submit', function (event) {
        if (event.defaultPrevented) return;
        var message = form.getAttribute('data-confirm') || 'Are you sure?';
        if (!window.confirm(message)) event.preventDefault();
      });
    });
  }

  function initSubmitState() {
    document.querySelectorAll('form').forEach(function (form) {
      form.addEventListener('submit', function (event) {
        if (event.defaultPrevented) return;
        var submitter = event.submitter || form.querySelector('button[type="submit"]');
        if (submitter && !submitter.disabled) {
          submitter.classList.add('is-busy');
          submitter.setAttribute('aria-busy', 'true');
        }
      });
    });
  }

  function copyText(text) {
    if (navigator.clipboard && window.isSecureContext) {
      return navigator.clipboard.writeText(text);
    }
    return new Promise(function (resolve, reject) {
      var area = document.createElement('textarea');
      area.value = text;
      area.setAttribute('readonly', '');
      area.style.position = 'fixed';
      area.style.opacity = '0';
      document.body.appendChild(area);
      area.select();
      try {
        if (document.execCommand('copy')) resolve(); else reject(new Error('copy failed'));
      } catch (e) { reject(e); }
      document.body.removeChild(area);
    });
  }

  var COPY_ICON = '<svg class="icon icon-sm" viewBox="0 0 24 24" aria-hidden="true"><rect x="9" y="9" width="12" height="12" rx="2"/><path d="M5 15V5a2 2 0 0 1 2-2h10"/></svg>';
  var CHECK_ICON = '<svg class="icon icon-sm" viewBox="0 0 24 24" aria-hidden="true"><path d="m5 12 5 5L20 6"/></svg>';

  function initCopy() {
    document.querySelectorAll('pre.snippet').forEach(function (pre) {
      if (pre.parentElement && pre.parentElement.classList.contains('snippet-wrap')) return;
      var wrap = document.createElement('div');
      wrap.className = 'snippet-wrap';
      pre.parentNode.insertBefore(wrap, pre);
      wrap.appendChild(pre);
      var button = document.createElement('button');
      button.type = 'button';
      button.className = 'copy-btn';
      button.setAttribute('aria-label', 'Copy command');
      button.setAttribute('data-tip', 'Copy');
      button.innerHTML = COPY_ICON;
      button.addEventListener('click', function () {
        copyText(pre.textContent).then(function () {
          button.innerHTML = CHECK_ICON;
          button.classList.add('copied');
          window.setTimeout(function () {
            button.innerHTML = COPY_ICON;
            button.classList.remove('copied');
          }, 1400);
        });
      });
      wrap.appendChild(button);
    });
    document.querySelectorAll('[data-copy]').forEach(function (button) {
      button.addEventListener('click', function () {
        var value = button.getAttribute('data-copy') || '';
        copyText(value).then(function () {
          var previous = button.textContent;
          button.textContent = 'Copied';
          window.setTimeout(function () { button.textContent = previous; }, 1400);
        });
      });
    });
  }

  var MAX_LOG_NODES = 4000;

  function highlightLogLine(line) {
    var span = document.createElement('span');
    if (line.indexOf('[ERROR]') !== -1) span.className = 'err';
    else if (line.indexOf('[WARN]') !== -1) span.className = 'warn';
    else if (line.indexOf('[STATE]') !== -1) span.className = 'state';
    span.textContent = line + '\n';
    return span;
  }

  function trimLog(pre) {
    while (pre.childNodes.length > MAX_LOG_NODES) pre.removeChild(pre.firstChild);
  }

  function initLogStreams() {
    document.querySelectorAll('pre[data-log-stream]').forEach(function (pre) {
      var url = pre.getAttribute('data-log-stream');
      var shell = pre.closest('.log-shell');
      var status = shell ? shell.querySelector('[data-log-status]') : null;
      var auto = shell ? shell.querySelector('[data-log-autoscroll]') : null;
      var active = pre.getAttribute('data-log-active') === 'true';
      var follow = true;

      function setStatus(kind, text) {
        if (!status) return;
        status.classList.remove('live', 'error');
        if (kind) status.classList.add(kind);
        var label = status.querySelector('[data-log-status-text]');
        if (label) label.textContent = text;
      }
      function scroll() {
        if (follow) pre.scrollTop = pre.scrollHeight;
      }
      if (auto) {
        auto.addEventListener('change', function () {
          follow = auto.checked;
          if (follow) scroll();
        });
      }
      // Pause following when the reader scrolls up manually.
      pre.addEventListener('scroll', function () {
        var atBottom = pre.scrollHeight - pre.scrollTop - pre.clientHeight < 24;
        if (!atBottom && follow && auto) { follow = false; auto.checked = false; }
        else if (atBottom && !follow && auto) { follow = true; auto.checked = true; }
      }, { passive: true });

      var lines = (pre.textContent || '').split('\n');
      pre.textContent = '';
      if (lines.length && lines[lines.length - 1] === '') lines.pop();
      if (!lines.length) {
        var empty = document.createElement('span');
        empty.className = 'empty';
        empty.textContent = 'No output yet.';
        pre.appendChild(empty);
      } else {
        lines.forEach(function (line) { pre.appendChild(highlightLogLine(line)); });
      }
      scroll();

      if (!url || !window.EventSource) return;
      if (!active && pre.getAttribute('data-log-live') !== 'true') {
        setStatus('', 'Complete');
        return;
      }

      var source = new EventSource(url);
      var ended = false;
      source.onopen = function () { setStatus('live', 'Live'); };
      source.onmessage = function (event) {
        if (!event.data) return;
        var empty = pre.querySelector('.empty');
        if (empty) pre.removeChild(empty);
        event.data.split('\n').forEach(function (line) {
          if (line !== '') pre.appendChild(highlightLogLine(line));
        });
        trimLog(pre);
        scroll();
      };
      source.addEventListener('end', function () {
        ended = true;
        source.close();
        setStatus('', 'Finished');
        scroll();
      });
      source.onerror = function () {
        if (ended) return;
        if (source.readyState === EventSource.CLOSED) setStatus('error', 'Disconnected');
        else setStatus('error', 'Reconnecting…');
      };
      window.addEventListener('beforeunload', function () { source.close(); });
    });
  }

  function initTooltips() {
    var bubble = null;
    var active = null;
    function ensureBubble() {
      if (!bubble) {
        bubble = document.createElement('div');
        bubble.className = 'tooltip';
        bubble.setAttribute('role', 'tooltip');
        bubble.hidden = true;
        document.body.appendChild(bubble);
      }
      return bubble;
    }
    function place(target) {
      var el = ensureBubble();
      var rect = target.getBoundingClientRect();
      var margin = 8;
      var width = el.offsetWidth;
      var height = el.offsetHeight;
      var left = rect.left + rect.width / 2 - width / 2;
      left = Math.max(margin, Math.min(left, window.innerWidth - width - margin));
      var top = rect.top - height - 8;
      if (top < margin) top = rect.bottom + 8;
      el.style.left = Math.round(left) + 'px';
      el.style.top = Math.round(top) + 'px';
    }
    function show(target) {
      var text = target.getAttribute('data-tip');
      if (!text) return;
      active = target;
      var el = ensureBubble();
      el.textContent = text;
      el.hidden = false;
      place(target);
    }
    function hide(target) {
      if (target && target !== active) return;
      active = null;
      if (bubble) bubble.hidden = true;
    }
    document.addEventListener('mouseenter', function (e) {
      var t = e.target.closest ? e.target.closest('[data-tip]') : null;
      if (t) show(t);
    }, true);
    document.addEventListener('mouseleave', function (e) {
      var t = e.target.closest ? e.target.closest('[data-tip]') : null;
      if (t) hide(t);
    }, true);
    document.addEventListener('focusin', function (e) {
      var t = e.target.closest ? e.target.closest('[data-tip]') : null;
      if (t) show(t);
    });
    document.addEventListener('focusout', function (e) {
      var t = e.target.closest ? e.target.closest('[data-tip]') : null;
      if (t) hide(t);
    });
    document.addEventListener('click', function (e) {
      if (active) hide(active);
    });
    window.addEventListener('scroll', function () { hide(); }, true);
    window.addEventListener('resize', function () { hide(); });
  }

  function initAutoRefresh() {
    document.querySelectorAll('[data-refresh-seconds]').forEach(function (node) {
      var seconds = parseInt(node.getAttribute('data-refresh-seconds'), 10);
      if (!seconds || seconds < 2) return;
      window.setTimeout(function () { window.location.reload(); }, seconds * 1000);
    });
  }

  // Strategy-dependent form sections: show only the fields that matter for the
  // selected build strategy. Fields stay in the DOM so the server always gets
  // the full form.
  function initStrategyFields() {
    var strategy = document.getElementById('build_strategy');
    if (!strategy) return;
    var groups = document.querySelectorAll('[data-strategy]');
    function apply() {
      var value = strategy.value;
      groups.forEach(function (group) {
        var values = (group.getAttribute('data-strategy') || '').split(/\s+/);
        var on = values.indexOf(value) !== -1;
        group.hidden = !on;
        group.querySelectorAll('input, select, textarea').forEach(function (field) {
          if (field.name === 'name' || field.name === 'branch') return;
          field.disabled = !on;
        });
      });
    }
    strategy.addEventListener('change', apply);
    apply();
  }

  // Mark the TOC entry of the section nearest to the viewport.
  function initGuideToc() {
    var steps = document.querySelector('.guide-steps');
    if (!steps) return;
    var container = steps.closest('.card');
    if (container && container.parentNode) {
      var layout = document.createElement('div');
      layout.className = 'guide-layout';
      container.parentNode.insertBefore(layout, container);
      var toc = document.createElement('nav');
      toc.className = 'guide-toc card';
      toc.setAttribute('aria-label', 'Guide steps');
      layout.appendChild(toc);
      var holder = document.createElement('div');
      layout.appendChild(holder);
      holder.appendChild(container);
      steps.querySelectorAll('.guide-step').forEach(function (step, index) {
        var heading = step.querySelector('h2');
        if (!heading) return;
        var num = step.querySelector('.step-num');
        var id = 'step-' + (index + 1);
        step.id = id;
        var link = document.createElement('a');
        link.href = '#' + id;
        var badge = document.createElement('span');
        badge.className = 'num';
        badge.textContent = num ? num.textContent.trim() : String(index + 1);
        link.appendChild(badge);
        link.appendChild(document.createTextNode(heading.textContent.trim()));
        toc.appendChild(link);
      });
    }
    var toc = document.querySelector('.guide-toc');
    if (!toc) return;
    var links = Array.prototype.slice.call(toc.querySelectorAll('a[href^="#"]'));
    var sections = links.map(function (a) { return document.getElementById(a.getAttribute('href').slice(1)); }).filter(Boolean);
    if (!sections.length || !('IntersectionObserver' in window)) return;
    var observer = new IntersectionObserver(function (entries) {
      entries.forEach(function (entry) {
        if (!entry.isIntersecting) return;
        links.forEach(function (a) { a.classList.toggle('active', a.getAttribute('href') === '#' + entry.target.id); });
      });
    }, { rootMargin: '-15% 0px -70% 0px' });
    sections.forEach(function (s) { observer.observe(s); });
    links.forEach(function (a) {
      a.addEventListener('click', function (event) {
        var target = document.getElementById(a.getAttribute('href').slice(1));
        if (!target) return;
        event.preventDefault();
        target.scrollIntoView({ behavior: 'smooth', block: 'center' });
        target.setAttribute('tabindex', '-1');
        target.focus({ preventScroll: true });
      });
    });
  }

  document.addEventListener('DOMContentLoaded', function () {
    initTheme();
    initSidebar();
    initTableLabels();
    initConfirm();
    initSubmitState();
    initCopy();
    initLogStreams();
    initTooltips();
    initAutoRefresh();
    initStrategyFields();
    initGuideToc();
  });
})();
