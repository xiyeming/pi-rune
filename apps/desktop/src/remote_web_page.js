(() => {
  const $ = (id) => document.getElementById(id);

  if (window.opener) { try { window.opener = null; } catch {} }

  function isEmbeddedOrHidden() {
    try { if (window.top !== window.self) return true; } catch { return true; }
    return !!document.hidden;
  }

  function isDenyOption(label) {
    return /拒绝|Block|取消|Cancel|否\b|不允许/i.test(String(label || ''));
  }

  // Hold-to-confirm (700ms) for allow/approve actions on mobile: defeats 1-tap overlay tapjacking,
  // accidental pocket taps and untrusted script-simulated clicks (event.isTrusted is checked).
  // Deny/cancel actions never use this (single tap, fail-safe direction).
  function bindHoldConfirm(btn, onConfirm, durationMs) {
    const holdMs = durationMs || 700;
    const orig = btn.textContent || '';
    btn.classList.add('hold-btn');
    btn.setAttribute('data-hold-label', orig);
    const fill = document.createElement('i');
    fill.className = 'hold-fill';
    const lab = document.createElement('span');
    lab.className = 'hold-label';
    lab.textContent = orig;
    btn.textContent = '';
    btn.append(fill, lab);
    btn.addEventListener('contextmenu', e => e.preventDefault());

    let raf = 0, t0 = 0, pid = null, suppressClickUntil = 0, restoreTimer = 0, twoStepUntil = 0;

    const resetVisual = () => {
      if (raf) cancelAnimationFrame(raf);
      raf = 0;
      fill.style.width = '0%';
      lab.textContent = orig;
    };
    const flash = (msg, ms) => {
      clearTimeout(restoreTimer);
      fill.style.width = '0%';
      lab.textContent = msg;
      restoreTimer = setTimeout(() => { lab.textContent = orig; }, ms || 1100);
    };
    const finish = () => {
      resetVisual();
      suppressClickUntil = performance.now() + 900;
      if (isEmbeddedOrHidden()) { flash('隐藏或嵌入页面禁止批准', 1600); return; }
      lab.textContent = '已确认';
      onConfirm();
    };
    const cancelHold = (hint) => {
      if (!raf) return;
      cancelAnimationFrame(raf);
      raf = 0;
      fill.style.width = '0%';
      lab.textContent = orig;
      if (hint) flash('请长按 0.7 秒确认允许', 1000);
    };
    const step = () => {
      const el = performance.now() - t0;
      const pct = Math.min(100, (el / holdMs) * 100);
      fill.style.width = pct + '%';
      lab.textContent = orig + ' (' + (el / 1000).toFixed(1) + 's)';
      if (el >= holdMs) { raf = 0; finish(); return; }
      raf = requestAnimationFrame(step);
    };

    btn.addEventListener('pointerdown', e => {
      if (btn.disabled) return;
      e.preventDefault();
      if (!e.isTrusted) { flash('已拦截非真实点击', 1200); return; }
      if (raf || pid !== null) return;
      pid = e.pointerId;
      try { btn.setPointerCapture(e.pointerId); } catch {}
      t0 = performance.now();
      raf = requestAnimationFrame(step);
    });
    const endPointer = (e, cancelled) => {
      if (pid !== e.pointerId) return;
      pid = null;
      try { btn.releasePointerCapture(e.pointerId); } catch {}
      cancelHold(!cancelled);
    };
    btn.addEventListener('pointerup', e => endPointer(e, false));
    btn.addEventListener('pointercancel', e => endPointer(e, true));
    btn.addEventListener('lostpointercapture', e => { if (pid === e.pointerId) { pid = null; cancelHold(false); } });

    // Keyboard accessibility (Enter/Space twice within 2s); synthetic click (isTrusted=false) is always rejected.
    btn.addEventListener('click', e => {
      e.preventDefault();
      if (performance.now() < suppressClickUntil || btn.disabled) return;
      if (!e.isTrusted) { flash('已拦截非真实点击', 1200); return; }
      if (isEmbeddedOrHidden()) { flash('隐藏或嵌入页面禁止批准', 1600); return; }
      const now = performance.now();
      if (now < twoStepUntil) { twoStepUntil = 0; finish(); }
      else { twoStepUntil = now + 2000; flash('再按一次键盘确认（防误触）', 1900); }
    });
  }

  // Expose only stateless UI guard helpers (no token/secret/API access) for browser verification.
  window.PiRuneSecurity = { bindHoldConfirm, isDenyOption, isEmbeddedOrHidden };

  const input = $('input');
  const BUILTIN_CMDS = [
    { name: 'compact', description: '压缩当前上下文' },
    { name: 'handoff', description: '交接上下文到新会话' },
    { name: 'model', description: '切换模型' },
    { name: 'thinking', description: '切换思考档位' },
    { name: 'review', description: '代码审查' },
  ];
  const state = {
    sessionId: null, sessionCwd: '', es: null, streaming: false, lastMsgFetch: 0, lastRenderSig: '',
    messages: [], commands: [], permsBySess: new Map(), overview: null, attachments: [], projFilter: '',
    msgLoadedFor: null, userPicked: false, autoFallbackDone: false,
    historyItems: [], historyCursor: null, historyHasMore: false, liveTail: [], loadingOlder: false, lastTailReq: 0,
    historyLoading: true, diskInitDone: false, rpcMsgDone: false,
    pendingEcho: [], sendingPrompt: false, lastSendAt: 0, lastHttpPollAt: 0, httpPollInflight: false,
    sessionFile: null, mergingToLive: false,
    currentModel: null, models: [], modelModalOpen: false, modelLoading: false, modelSwitching: false, modelsErr: '', lastModelListSig: '',
    sug: { show: false, type: null, items: [], index: 0, start: 0, end: 0, dismissed: '' },
    fileReqSeq: 0,
  };

  async function api(path, opts = {}) {
    const res = await fetch(path, {
      credentials: 'same-origin',
      headers: { 'Content-Type': 'application/json', ...(opts.headers || {}) },
      ...opts,
    });
    if (res.status === 401) { showLogin(); throw new Error('unauthorized'); }
    const text = await res.text();
    let data = null;
    try { data = text ? JSON.parse(text) : null; } catch { data = { raw: text }; }
    if (!res.ok) throw new Error(data?.error || res.statusText || String(res.status));
    return data;
  }

  function showLogin() {
    if (state.es) { state.es.close(); state.es = null; }
    $('login').classList.remove('hidden');
  }

  $('loginForm').addEventListener('submit', async (e) => {
    e.preventDefault();
    $('loginErr').textContent = '';
    try {
      await api('/api/login', { method: 'POST', body: JSON.stringify({ token: $('tokenInput').value.trim() }) });
      $('login').classList.add('hidden');
      $('tokenInput').value = '';
      boot();
    } catch (err) {
      $('loginErr').textContent = err.message === 'unauthorized' ? '令牌不正确' : ('连接失败：' + err.message);
    }
  });

  let booted = false;
  async function boot() {
    if (booted) return;
    booted = true;
    try {
      const ov = await api('/api/overview');
      state.overview = ov;
      $('newCwd').value = ov.defaultCwd || '';
      $('connPill').textContent = '已连接';
      $('connPill').className = 'pill on';
      updateSecurityBar(ov.badge);
      renderSessionList();

      // Priority 1: last open web session if still alive in this server.
      const saved = localStorage.getItem('pirune_web_session');
      const liveSess = ov.sessions.find(s => s.live || s.id === 'desktop-live');
      const savedObj = saved && ov.sessions.find(s => s.id === saved);
      if (savedObj) {
        openSession(savedObj.id, savedObj.title, savedObj.cwd);
        return;
      }
      if (liveSess) {
        openSession(liveSess.id, liveSess.title, liveSess.cwd);
        return;
      }
      // Priority 2: session currently open in desktop GUI (restored into independent pi child).
      if (ov.activeDesktop && ov.activeDesktop.sessionFile) {
        if (await openSessionPath(ov.activeDesktop.sessionFile, ov.activeDesktop.cwd || ov.defaultCwd)) return;
      }
      // Priority 3: most recent history file for default project (or overall newest).
      const recs = ov.recentFiles || [];
      const pref = recs.filter(f => f.cwd === ov.defaultCwd);
      const pick = pref[0] || recs[0];
      if (pick && await openSessionPath(pick.path, pick.cwd || ov.defaultCwd)) return;
      // Priority 4: any already active web session, else friendly idle prompt.
      if (ov.sessions.length) {
        const last = ov.sessions[ov.sessions.length - 1];
        openSession(last.id, last.title, last.cwd);
      } else {
        $('curSessName').textContent = '未选择会话（输入消息即可新建）';
        $('msgs').innerHTML = '';
        const e = document.createElement('div');
        e.className = 'empty';
        e.textContent = '可直接在下方输入问题开始新会话；或点右上角「会话」选择历史记录。';
        $('msgs').appendChild(e);
      }
    } catch (err) {
      booted = false;
      if (err.message !== 'unauthorized') flashStatus('连接失败：' + (err.message || err), true);
    }
  }

  function permMapFor(sid) {
    if (!state.permsBySess.has(sid)) state.permsBySess.set(sid, new Map());
    return state.permsBySess.get(sid);
  }

  function sessionDisplayTitle(id, fallback) {
    const s = (state.overview?.sessions || []).find(x => x.id === id);
    return (s && s.title) || fallback || id;
  }

  function switchToSessionId(id) {
    state.userPicked = true;
    const s = (state.overview?.sessions || []).find(x => x.id === id);
    openSession(id, s ? s.title : sessionDisplayTitle(id), s ? s.cwd : state.sessionCwd);
    $('drawer').classList.remove('open');
  }

  async function openSessionPath(path, cwd) {
    // Fast client-side reuse: never open a second child on a file already open in a web session or desktop.
    const ov = state.overview;
    if (ov) {
      // Desktop's currently open file ALWAYS uses desktop-live (single process, true two-way live sync).
      if (ov.activeDesktop?.sessionFile === path) {
        const liveS = (ov.sessions || []).find(s => s.live || s.id === 'desktop-live');
        if (liveS) {
          openSession(liveS.id, liveS.title || '桌面当前会话（实时同步）', liveS.cwd || cwd);
          return true;
        }
      }
      const openWeb = (ov.sessions || []).find(s => s.sessionFile && s.sessionFile === path && !s.live);
      if (openWeb) {
        openSession(openWeb.id, openWeb.title, openWeb.cwd, openWeb.sessionFile || path);
        return true;
      }
    }
    flashStatus('正在恢复历史会话…');
    try {
      const r = await api('/api/sessions', { method: 'POST', body: JSON.stringify({ cwd: cwd || undefined, sessionPath: path }) });
      openSession(r.sessionId, r.live ? (r.title || '桌面当前会话（实时同步）') : (r.title || path.split('/').pop()), r.cwd || cwd, r.sessionFile || path);
      refreshOverview();
      flashStatus('');
      return true;
    } catch (e) {
      flashStatus('打开会话失败：' + (e.message || e), true);
      return false;
    }
  }

  async function refreshOverview(limit) {
    try {
      const ov = await api('/api/overview' + (limit ? ('?recent=' + encodeURIComponent(limit)) : ''));
      state.overview = ov;
      if (ov.badge) updateSecurityBar(ov.badge);
      renderSessionList();
      updateDeskSyncBanner();
    } catch {}
  }

  function relTime(ms) {
    if (!ms) return '';
    const d = Date.now() - Number(ms);
    if (d < 60 * 1000) return '刚刚';
    if (d < 3600 * 1000) return Math.floor(d / 60000) + '分钟前';
    if (d < 86400 * 1000) return Math.floor(d / 3600000) + '小时前';
    if (d < 7 * 86400 * 1000) return Math.floor(d / 86400000) + '天前';
    const dt = new Date(Number(ms));
    const mm = String(dt.getMonth() + 1).padStart(2, '0');
    const dd = String(dt.getDate()).padStart(2, '0');
    return dt.getFullYear() === new Date().getFullYear() ? (mm + '-' + dd) : (dt.getFullYear() + '-' + mm + '-' + dd);
  }

  function shortDir(cwd) {
    if (!cwd) return '';
    const parts = String(cwd).replace(/\/+$/, '').split('/');
    return parts[parts.length - 1] || cwd;
  }

  function renderSessionList() {
    const ov = state.overview;
    if (!ov) return;
    const box = $('sessList');
    box.textContent = '';
    const fq = $('sessFilter').value.trim().toLowerCase();

    // Project filter chips + new-session cwd dropdown
    const projects = [];
    for (const f of (ov.recentFiles || [])) {
      if (f.cwd && !projects.includes(f.cwd)) projects.push(f.cwd);
    }
    if (state.projFilter && !projects.includes(state.projFilter)) state.projFilter = '';
    const pc = $('projChips');
    if (pc) {
      pc.textContent = '';
      const mkChip = (label, val) => {
        const b = document.createElement('button');
        b.type = 'button';
        b.className = 'proj-chip' + (state.projFilter === val ? ' on' : '');
        b.textContent = label;
        b.onclick = () => { state.projFilter = val; renderSessionList(); };
        pc.appendChild(b);
      };
      if (projects.length > 1) {
        mkChip('全部项目', '');
        for (const cwd of projects.slice(0, 12)) mkChip(shortDir(cwd), cwd);
      }
    }
    const sel = $('newCwdSelect');
    if (sel) {
      const cur = sel.value;
      sel.textContent = '';
      const ph = document.createElement('option'); ph.value = ''; ph.textContent = '选择常用项目目录填入…'; sel.appendChild(ph);
      for (const cwd of projects.slice(0, 30)) {
        const o = document.createElement('option'); o.value = cwd; o.textContent = cwd; sel.appendChild(o);
      }
      if (cur && projects.includes(cur)) sel.value = cur;
    }

    const matchKw = (obj) => !fq || [obj.title, obj.cwd, obj.name, obj.sid, obj.preview].filter(Boolean).join(' ').toLowerCase().includes(fq);

    const mkItem = ({ title, sub, tags = [], active = false, onClick, onClose }) => {
      const d = document.createElement('div');
      d.className = 'sess-item' + (active ? ' active' : '');
      const top = document.createElement('div'); top.className = 'top';
      const t = document.createElement('div'); t.className = 't'; t.textContent = title;
      top.appendChild(t);
      for (const tg of tags) {
        const sp = document.createElement('span'); sp.className = 'sess-tag ' + tg.cls; sp.textContent = tg.text;
        top.appendChild(sp);
      }
      d.appendChild(top);
      if (sub) { const s = document.createElement('div'); s.className = 'sub'; s.textContent = sub; s.title = sub; d.appendChild(s); }
      if (active) {
        const ct = document.createElement('span'); ct.className = 'sess-tag cur'; ct.textContent = '当前';
        top.insertBefore(ct, top.children[1] || null);
      }
      if (onClose) {
        const x = document.createElement('button');
        x.type = 'button'; x.className = 'sess-close'; x.textContent = '×'; x.title = '关闭这个网页会话子进程';
        x.onclick = (ev) => { ev.stopPropagation(); onClose(); };
        d.appendChild(x);
      }
      d.onclick = onClick;
      box.appendChild(d);
    };

    // Section 1: live / active sessions
    const act = (ov.sessions || []).filter(s => matchKw({ title: s.title, cwd: s.cwd }));
    const h1 = document.createElement('div'); h1.className = 'sess-sec';
    h1.textContent = '当前与运行中的会话（' + (ov.sessions || []).length + '）';
    box.appendChild(h1);
    const hint = document.createElement('div'); hint.className = 'sess-sub-hint';
    hint.textContent = '「桌面实时」与电脑窗口当前会话同步；「网页会话」独立运行，切换互不打断。';
    box.appendChild(hint);
    for (const s of act) {
      const tags = [];
      if (s.live) tags.push({ text: '桌面实时', cls: 'live' });
      if (s.pending > 0) tags.push({ text: '待审批 ' + s.pending, cls: 'warn' });
      if (s.busy) tags.push({ text: '生成中', cls: 'busy' });
      mkItem({
        title: s.live ? '桌面当前会话（实时同步）' : (s.title || s.id),
        sub: (s.cwd || '') + (s.live ? '' : (' · 网页独立会话' + (s.pending ? ' · ' + s.pending + ' 条待审批' : ''))),
        tags,
        active: state.sessionId === s.id,
        onClick: () => switchToSessionId(s.id),
        onClose: s.live ? null : (async () => {
          try {
            await api('/api/sessions/' + encodeURIComponent(s.id) + '/close', { method: 'POST' });
            state.permsBySess.delete(s.id);
            if (state.sessionId === s.id) {
              const liveS = (state.overview?.sessions || []).find(x => x.live);
              if (liveS) switchToSessionId(liveS.id);
              else {
                if (state.es) { state.es.close(); state.es = null; }
                state.sessionId = null;
                state.messages = [];
                renderMessages();
                $('curSessName').textContent = '未选择会话（可从下方选择或新建）';
                $('sessKind').style.display = 'none';
                renderPerm();
              }
            }
            updatePermBanner();
            refreshOverview(200);
            flashStatus('已关闭该网页会话子进程（历史记录仍保留在磁盘上）');
          } catch (e) { flashStatus('关闭失败：' + (e.message || e), true); }
        }),
      });
    }

    // Section 2: history files
    const files = (ov.recentFiles || []).filter(f => (!state.projFilter || f.cwd === state.projFilter) && matchKw(f));
    const h2 = document.createElement('div'); h2.className = 'sess-sec';
    h2.textContent = '历史会话（' + files.length + ' 条，点击恢复并切换）';
    box.appendChild(h2);
    const hint2 = document.createElement('div'); hint2.className = 'sess-sub-hint';
    hint2.textContent = '已在运行的历史直接切到对应进程；未打开的在后台恢复，不打断电脑窗口当前会话。';
    box.appendChild(hint2);
    // Map canonical sessionFile -> running session id for 1-tap instant switch
    const fileMap = new Map();
    for (const s of (ov.sessions || [])) {
      if (s.sessionFile && !s.live) fileMap.set(s.sessionFile, s.id);
    }
    for (const s of (ov.sessions || [])) {
      if (s.sessionFile && s.live) fileMap.set(s.sessionFile, s.id);
    }
    for (const f of files) {
      const runningId = fileMap.get(f.path);
      const isDesktopCur = !runningId && ov.activeDesktop?.sessionFile && ov.activeDesktop.sessionFile === f.path && (ov.sessions || []).some(s => s.live);
      const tags = [];
      if (runningId) tags.push({ text: runningId === LIVE_ID_CONST ? '桌面实时' : '已打开', cls: runningId === LIVE_ID_CONST ? 'live' : 'opened' });
      if (isDesktopCur) tags.push({ text: '桌面当前', cls: 'live' });
      const active = state.sessionId && (state.sessionId === runningId || (isDesktopCur && state.sessionId === LIVE_ID_CONST));
      const sub = [relTime(f.mtime), f.project || shortDir(f.cwd)].filter(Boolean).join(' · ') + ' · ' + (f.cwd || '');
      mkItem({
        title: f.title || f.name,
        sub,
        tags,
        active,
        onClick: () => {
          $('drawer').classList.remove('open');
          if (runningId) switchToSessionId(runningId);
          else if (isDesktopCur) switchToSessionId(LIVE_ID_CONST);
          else { state.userPicked = true; openSessionPath(f.path, f.cwd); }
        },
      });
    }
    if (!files.length) {
      const d = document.createElement('div'); d.className = 'empty'; d.style.marginTop = '16px';
      d.textContent = fq || state.projFilter ? '没有符合筛选条件的历史会话' : '没有找到历史 .jsonl 会话文件';
      box.appendChild(d);
    }
  }

  function updatePermBadgeLive(sid) {
    const s = (state.overview?.sessions || []).find(x => x.id === sid);
    if (s && s.pending > 0) s.pending = Math.max(0, s.pending - 1);
    if ($('drawer').classList.contains('open')) renderSessionList();
  }

  function updateDeskSyncBanner() {
    let bn = document.getElementById('deskSyncBanner');
    if (!bn) {
      bn = document.createElement('div');
      bn.id = 'deskSyncBanner';
      const perm = document.getElementById('perm');
      perm.parentNode.insertBefore(bn, perm);
    }
    const df = state.overview?.activeDesktop?.sessionFile;
    const curSf = state.sessionFile;
    const liveAvailable = (state.overview?.sessions || []).some(s => s.live || s.id === LIVE_ID_CONST);
    const shouldShow = !state.mergingToLive && state.sessionId !== LIVE_ID_CONST && curSf && df && curSf === df && liveAvailable;
    bn.classList.toggle('show', !!shouldShow);
    if (shouldShow) {
      bn.textContent = '🔁 电脑桌面也打开了这个会话（目前网页与桌面各走独立进程不同步） · 点击合并为「桌面实时同步」';
      bn.onclick = mergeCurrentSessionIntoDesktop;
    }
  }

  async function mergeCurrentSessionIntoDesktop() {
    if (state.mergingToLive || !state.sessionFile) return;
    state.mergingToLive = true;
    updateDeskSyncBanner();
    flashStatus('正在让电脑切换到该会话并建立实时同步…');
    try {
      const r = await api('/api/desktop/sync-session', {
        method: 'POST',
        body: JSON.stringify({ sessionPath: state.sessionFile }),
      });
      const sf = r.sessionFile || state.sessionFile;
      state.mergingToLive = false;
      openSession(LIVE_ID_CONST, '桌面当前会话（实时同步）', r.cwd || state.sessionCwd, sf);
      refreshOverview(200);
      flashStatus('已合并为桌面实时同步：电脑与手机现在共用同一个会话，双向实时更新');
    } catch (e) {
      state.mergingToLive = false;
      updateDeskSyncBanner();
      flashStatus('切换实时同步失败：' + (e.message || e), true);
    }
  }

  function updatePermBanner() {
    let bn = document.getElementById('permBanner');
    if (!bn) {
      bn = document.createElement('div');
      bn.id = 'permBanner';
      bn.className = '';
      const perm = document.getElementById('perm');
      perm.parentNode.insertBefore(bn, perm);
    }
    let count = 0, firstSid = null;
    for (const [sid, m] of state.permsBySess.entries()) {
      if (sid !== state.sessionId && m && m.size > 0) {
        count += m.size;
        if (!firstSid) firstSid = sid;
      }
    }
    if (!count || !firstSid) { bn.classList.remove('show'); return; }
    bn.classList.add('show');
    bn.textContent = '🔔 会话「' + sessionDisplayTitle(firstSid) + '」有 ' + count + ' 条权限审批待处理 · 点击立即切换';
    bn.onclick = () => switchToSessionId(firstSid);
  }

  const LIVE_ID_CONST = 'desktop-live';

  $('sessFilter').addEventListener('input', renderSessionList);
  setInterval(() => { if ($('drawer').classList.contains('open')) refreshOverview(200); }, 5000);
  function openSessionDrawer() {
    $('drawer').classList.add('open');
    renderSessionList();
    refreshOverview(200);
  }
  $('sessBtn').onclick = openSessionDrawer;
  const caretEl = $('sessCaret');
  if (caretEl) caretEl.onclick = openSessionDrawer;
  $('sessTitleWrap').onclick = openSessionDrawer;
  $('closeDrawer').onclick = () => $('drawer').classList.remove('open');
  $('drawer').onclick = (e) => { if (e.target === $('drawer')) $('drawer').classList.remove('open'); };
  const cwdSel = $('newCwdSelect');
  if (cwdSel) cwdSel.onchange = () => { if (cwdSel.value) $('newCwd').value = cwdSel.value; };
  $('createSess').onclick = async () => {
    const cwd = $('newCwd').value.trim();
    if (!cwd) { flashStatus('请先填写或选择工作目录', true); return; }
    try {
      state.userPicked = true;
      const r = await api('/api/sessions', { method: 'POST', body: JSON.stringify({ cwd }) });
      openSession(r.sessionId, r.title, r.cwd);
      $('drawer').classList.remove('open');
      refreshOverview(200);
    } catch (e) { flashStatus('新建会话失败：' + e.message, true); }
  };

  function openSession(id, title, cwd, sFile) {
    state.sessionId = id;
    const metaSess = (state.overview?.sessions || []).find(x => x.id === id);
    state.sessionFile = sFile || (metaSess && metaSess.sessionFile) || null;
    state.msgLoadedFor = null;
    if (cwd) state.sessionCwd = cwd;
    state.messages = [];
    state.historyItems = [];
    state.historyCursor = null;
    state.historyHasMore = false;
    state.liveTail = [];
    state.pendingEcho = [];
    state.sendingPrompt = false;
    setSendBusy(false);
    state.loadingOlder = false;
    state.historyLoading = true;
    state.diskInitDone = false;
    state.rpcMsgDone = false;
    state.lastRenderSig = '';
    hideSuggest();
    renderPerm();
    updatePermBanner();
    renderAttachments();
    renderMessages();
    localStorage.setItem('pirune_web_session', id);
    const isLive = id === LIVE_ID_CONST;
    const kindEl = $('sessKind');
    if (kindEl) {
      kindEl.style.display = '';
      kindEl.textContent = isLive ? '桌面实时同步' : '网页会话';
      kindEl.className = isLive ? 'sess-kind' : 'sess-kind indep';
    }
    if (state.es) state.es.close();
    const sid = id;
    flashStatus('加载会话消息中…');
    // Start fetching disk page 1 IMMEDIATELY (parallel with SSE connect, saves a public HTTPS round-trip).
    loadInitialDiskPage(sid);
    // Timeout guard: never spin forever on a very slow public link.
    setTimeout(() => {
      if (state.sessionId === sid && state.historyLoading) {
        state.historyLoading = false;
        state.lastRenderSig = '';
        renderMessages();
        flashStatus('会话加载较慢，可点「刷新」重试或切换其他会话', true);
      }
    }, 12000);
    const es = new EventSource('/api/sessions/' + encodeURIComponent(sid) + '/events');
    state.es = es;
    es.onopen = () => {
      if (state.es !== es) return;
      $('connPill').textContent = '已连接';
      $('connPill').className = 'pill on';
      sendCommand({ type: 'get_commands' }, 'commands').catch(() => {});
      sendCommand({ type: 'get_state' }, 'livestate').catch(() => {});
    };
    es.onerror = () => {
      if (state.es !== es) return;
      if (es.readyState === EventSource.CLOSED) {
        $('connPill').textContent = '会话已关闭';
        $('connPill').className = 'pill';
      } else {
        $('connPill').textContent = '重连中…';
        $('connPill').className = 'pill';
      }
    };
    es.onmessage = (ev) => {
      let rec; try { rec = JSON.parse(ev.data); } catch { return; }
      handleRecord(rec, sid);
    };
    $('curSessName').textContent = title || sessionDisplayTitle(id) || id;
    renderModelPill();
    prefillModelPill(id);
    updateDeskSyncBanner();
    if ($('drawer').classList.contains('open')) renderSessionList();
    setTimeout(() => {
      if (state.sessionId !== sid || state.msgLoadedFor === sid) return;
      // No get_messages snapshot arrived in 4s: never leave the page blank forever.
      if (sid === 'desktop-live' && !state.userPicked) {
        autoFallbackHistory();
      } else {
        requestMessages(true);
      }
    }, 4000);
  }

  function autoFallbackHistory() {
    if (state.userPicked || state.autoFallbackDone) return;
    state.autoFallbackDone = true;
    const ov = state.overview || {};
    const recs = (ov.recentFiles || []).filter(f => f.path && f.title && f.title !== '未命名会话' && f.path !== ov.activeDesktop?.sessionFile);
    if (!recs.length) {
      flashStatus('当前没有已加载对话，可点顶部「切换会话」选择或新建', true);
      return;
    }
    const pick = recs.find(f => f.cwd === ov.defaultCwd) || recs[0];
    flashStatus('桌面当前还没有已打开的对话，已自动为你打开最近的历史会话（点顶部「切换 ▾」可换）');
    openSessionPath(pick.path, pick.cwd);
  }

  function sendCommand(cmd, tag = 'web') {
    if (!state.sessionId) return Promise.resolve();
    return api('/api/sessions/' + encodeURIComponent(state.sessionId) + '/command', {
      method: 'POST',
      body: JSON.stringify({ tag, command: cmd }),
    });
  }

  function requestMessages(force = false) {
    if (!state.sessionId) return;
    const now = Date.now();
    if (!force && now - state.lastMsgFetch < 600) return;
    state.lastMsgFetch = now;
    sendCommand({ type: 'get_messages' }, 'webmsg').catch(() => {});
  }

  function handleRecord(rec, sid) {
    sid = sid || state.sessionId;
    if (rec.type === 'web_ui_resolved') {
      const m = state.permsBySess.get(sid);
      if (m) m.delete(rec.id);
      if (sid === state.sessionId) renderPerm();
      updatePermBanner();
      if ($('drawer').classList.contains('open')) renderSessionList();
      return;
    }
    if (rec.type === 'extension_ui_request') {
      if (['select', 'confirm', 'input', 'editor'].includes(rec.method)) {
        permMapFor(sid).set(rec.id, rec);
        if (sid === state.sessionId) renderPerm();
        updatePermBanner();
        if ($('drawer').classList.contains('open')) renderSessionList();
      } else if (rec.method === 'notify' && sid === state.sessionId) {
        flashStatus(rec.message || '');
      }
      return;
    }
    // Transcript / status updates belong ONLY to the session currently on screen.
    if (sid !== state.sessionId) return;
    if (rec.type === 'response') {
      if (rec.command === 'get_state' && rec.success && rec.data) {
        if (rec.data.model && typeof rec.data.model === 'object') {
          state.currentModel = rec.data.model;
          renderModelPill();
          if (state.modelModalOpen && !state.modelSwitching) {
            $('modelCurHint').textContent = '当前模型：' + modelDisplayName(state.currentModel);
            renderModelList();
          }
        }
      }
      if (rec.command === 'get_available_models' && rec.success && rec.data && Array.isArray(rec.data.models)) {
        state.models = rec.data.models;
        state.modelsErr = '';
        if (state.modelModalOpen) renderModelList();
      }
      if (rec.command === 'set_model') {
        if (rec.success && rec.data && typeof rec.data === 'object') {
          state.currentModel = rec.data;
          renderModelPill();
        } else if (!rec.success && !state.modelSwitching) {
          flashStatus('切换模型失败：' + (rec.error || ''), true);
        }
      }
      if (rec.command === 'get_commands' && rec.success && rec.data && Array.isArray(rec.data.commands)) {
        const map = new Map();
        for (const c of [...BUILTIN_CMDS, ...rec.data.commands]) {
          if (c && c.name) map.set(c.name, c);
        }
        state.commands = Array.from(map.values());
        updateSuggest();
      }
      if (rec.command === 'get_messages' && rec.success && rec.data && Array.isArray(rec.data.messages)) {
        state.msgLoadedFor = sid;
        // Auto-landing on an EMPTY desktop-live session hides real history — fall back once automatically.
        if (sid === 'desktop-live' && !state.userPicked && !state.autoFallbackDone && rec.data.messages.length === 0) {
          autoFallbackHistory();
          return;
        }
        state.rpcMsgDone = true;
        applyAuthoritativeMessages(rec.data.messages);
      } else if (!rec.success && rec.command === 'prompt') {
        if (state.pendingEcho && state.pendingEcho.length) state.pendingEcho.pop();
        recomputeDisplayed();
        state.lastRenderSig = '';
        renderMessages();
        flashStatus('发送被拒绝：' + (rec.error || ''), true);
      }
      return;
    }
    const t = rec.type;
    if (t === 'agent_start' || t === 'turn_start') setStreaming(true);
    if (t === 'tool_execution_start') { flashStatus('正在执行工具：' + (rec.toolName || rec.name || 'tool')); setStreaming(true); }
    if (t === 'tool_execution_end') { flashStatus(''); requestMessages(true); }
    if (t === 'message_update' || t === 'message_end') {
      const now = Date.now();
      if (now - state.lastTailReq > 1200) { state.lastTailReq = now; requestMessages(true); }
    }
    if (t === 'agent_end' || t === 'agent_settled') { setStreaming(false); requestMessages(true); }
    if (t === 'extension_error') flashStatus('扩展错误：' + (rec.error || ''), true);
  }

  function setStreaming(on) {
    state.streaming = on;
    $('statePill').textContent = on ? '生成中' : '空闲';
    $('statePill').className = on ? 'pill busy' : 'pill';
    $('stopBtn').classList.toggle('hidden', !on);
    $('sendBtn').textContent = on ? '插队' : '发送';
  }

  function flashStatus(text, bad = false) {
    const el = $('statusline');
    el.textContent = text || '';
    el.style.color = bad ? 'var(--danger)' : 'var(--accent)';
  }

  function openLightbox(src) {
    $('lbImg').src = src;
    $('lightbox').classList.remove('hidden');
  }
  $('lightbox').onclick = () => $('lightbox').classList.add('hidden');

  function msgImages(m) {
    const out = [];
    if (!m || !Array.isArray(m.content)) return out;
    for (const b of m.content) {
      if (b && b.type === 'image' && typeof b.data === 'string' && b.data.length > 16) {
        const mime = /^image\/(png|jpeg|jpg|webp|gif)$/i.test(b.mimeType || '') ? b.mimeType : 'image/png';
        out.push('data:' + mime + ';base64,' + b.data);
      }
    }
    return out;
  }

  function msgTextOnly(m) {
    if (!m) return '';
    if (typeof m.content === 'string') return m.content;
    const parts = [];
    if (Array.isArray(m.content)) {
      for (const b of m.content) if (b && b.type === 'text' && b.text) parts.push(b.text);
    }
    return parts.join('\n');
  }

  // Inline spans: multi-backtick code (` ```` ``), [label](https://...), bare URL, **bold**
  function appendInline(el, line) {
    const re = /(`+)([\s\S]*?)\1(?!`)|\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)|(https?:\/\/[^\s)<>]+)|\*\*([^*]+)\*\*/g;
    let last = 0, m;
    while ((m = re.exec(line)) !== null) {
      if (m.index > last) el.appendChild(document.createTextNode(line.slice(last, m.index)));
      if (m[1]) {
        const c = document.createElement('code'); c.className = 'inline-code'; c.textContent = m[2].trim();
        el.appendChild(c);
      } else if (m[3] && m[4]) {
        const a = document.createElement('a'); a.className = 'md-link'; a.href = m[4]; a.target = '_blank'; a.rel = 'noopener noreferrer'; a.textContent = m[3];
        el.appendChild(a);
      } else if (m[5]) {
        const a = document.createElement('a'); a.className = 'md-link'; a.href = m[5]; a.target = '_blank'; a.rel = 'noopener noreferrer'; a.textContent = m[5];
        el.appendChild(a);
      } else if (m[6]) {
        const b = document.createElement('b'); b.className = 'md-b'; b.textContent = m[6];
        el.appendChild(b);
      }
      last = re.lastIndex;
    }
    if (last < line.length) el.appendChild(document.createTextNode(line.slice(last)));
  }

  function isFenceOpen(line) {
    // CommonMark: up to 3 spaces indent, run of >=3 backticks or tildes; info string for backtick fences cannot contain backticks.
    const m = /^( {0,3})(`{3,}|~{3,})(.*)$/.exec(line);
    if (!m) return null;
    const ch = m[2][0], len = m[2].length, info = m[3].trim();
    if (ch === '`' && info.includes('`')) return null;
    return { ch, len, lang: info.split(/\s+/)[0].toLowerCase() };
  }

  function isFenceClose(line, fence) {
    if (!fence) return false;
    const trimmed = line.replace(/^ {0,3}/, '');
    let run = 0;
    while (run < trimmed.length && trimmed[run] === fence.ch) run++;
    return run >= fence.len && trimmed.slice(run).trim() === '';
  }

  function highlightInto(codeEl, code) {
    const re = /(?<com>#.*$|\/\/.*$)|(?<str>"(?:\\.|[^"\\])*"|'(?:\\.|[^'\\])*')|(?<num>\b\d+(?:\.\d+)?\b)|(?<kw>\b(?:fn|let|mut|pub|const|function|return|if|else|for|while|async|await|use|mod|struct|enum|impl|import|export|from|class|def|print|echo|cargo|git|sudo|true|false|null|None|Some)\b)/gm;
    let last = 0, m;
    while ((m = re.exec(code)) !== null) {
      if (m.index > last) codeEl.appendChild(document.createTextNode(code.slice(last, m.index)));
      const g = m.groups || {};
      const span = document.createElement('span');
      span.className = g.com ? 'tok-com' : g.str ? 'tok-str' : g.num ? 'tok-num' : 'tok-kw';
      span.textContent = m[0];
      codeEl.appendChild(span);
      last = re.lastIndex;
    }
    if (last < code.length) codeEl.appendChild(document.createTextNode(code.slice(last)));
  }

  function codeCard(code, lang) {
    const card = document.createElement('div'); card.className = 'code-card';
    const head = document.createElement('div'); head.className = 'code-head';
    const ls = document.createElement('span'); ls.textContent = lang || 'code';
    const btn = document.createElement('button'); btn.className = 'code-copy'; btn.textContent = '复制';
    btn.onclick = () => {
      const done = () => { btn.textContent = '已复制'; setTimeout(() => { btn.textContent = '复制'; }, 1400); };
      if (navigator.clipboard && window.isSecureContext) navigator.clipboard.writeText(code).then(done).catch(done);
      else { const ta = document.createElement('textarea'); ta.value = code; document.body.appendChild(ta); ta.select(); try { document.execCommand('copy'); } catch {} ta.remove(); done(); }
    };
    head.append(ls, btn);
    const pre = document.createElement('pre'); pre.className = 'code-body';
    const ce = document.createElement('code');
    highlightInto(ce, code);
    pre.appendChild(ce);
    card.append(head, pre);
    return card;
  }

  // Line-based CommonMark-lite renderer: strict fence state machine, 1-6 headings, nested lists.
  function renderMarkdown(text) {
    const wrap = document.createElement('div');
    const lines = String(text || '').replace(/\r\n?/g, '\n').split('\n');
    let i = 0;
    while (i < lines.length) {
      const line = lines[i];
      const f = isFenceOpen(line);
      if (f) {
        const buf = [];
        i++;
        while (i < lines.length && !isFenceClose(lines[i], f)) {
          buf.push(lines[i]);
          i++;
        }
        if (i < lines.length) i++; // consume closing fence line
        wrap.appendChild(codeCard(buf.join('\n'), f.lang));
        continue;
      }
      const t = line.trim();
      if (!t) { i++; continue; }
      const hm = /^(#{1,6})\s+(.*)$/.exec(t);
      if (hm) {
        const h = document.createElement('div');
        const lvl = Math.min(3, hm[1].length);
        h.className = 'md-h md-h' + lvl;
        appendInline(h, hm[2]);
        wrap.appendChild(h);
        i++; continue;
      }
      const ul = /^(\s*)[-*+]\s+(.*)$/.exec(line);
      if (ul) {
        const indent = ul[1].replace(/\t/g, '  ').length;
        const depth = Math.min(4, Math.floor(indent / 2));
        const li = document.createElement('div'); li.className = 'md-li';
        li.style.paddingLeft = (4 + depth * 18) + 'px';
        if (depth > 0) li.classList.add('md-sub');
        const b = document.createElement('span'); b.className = 'md-bullet'; b.textContent = depth > 0 ? '◦' : '•';
        const body = document.createElement('div'); body.className = 'md-li-body'; appendInline(body, ul[2]);
        li.append(b, body); wrap.appendChild(li); i++; continue;
      }
      const ol = /^(\s*)(\d+)[.)]\s+(.*)$/.exec(line);
      if (ol) {
        const indent = ol[1].replace(/\t/g, '  ').length;
        const depth = Math.min(4, Math.floor(indent / 2));
        const li = document.createElement('div'); li.className = 'md-li';
        li.style.paddingLeft = (4 + depth * 18) + 'px';
        const b = document.createElement('span'); b.className = 'md-bullet'; b.textContent = ol[2] + '.';
        const body = document.createElement('div'); body.className = 'md-li-body'; appendInline(body, ol[3]);
        li.append(b, body); wrap.appendChild(li); i++; continue;
      }
      // Merge consecutive plain lines into a paragraph separated by line breaks.
      const p = document.createElement('div'); p.className = 'md-p';
      appendInline(p, line);
      i++;
      while (i < lines.length && lines[i].trim() && !isFenceOpen(lines[i]) && !/^(#{1,6}\s|\s*[-*+]\s|\s*\d+[.)]\s)/.test(lines[i])) {
        p.appendChild(document.createElement('br'));
        appendInline(p, lines[i]);
        i++;
      }
      wrap.appendChild(p);
    }
    return wrap;
  }

  function makeImg(src) {
    const img = document.createElement('img');
    img.className = 'chat-img'; img.src = src; img.alt = '图片'; img.loading = 'lazy';
    img.onclick = () => openLightbox(src);
    return img;
  }

  function argSummary(name, args) {
    if (!args || typeof args !== 'object') return String(args || '').slice(0, 80);
    if (typeof args.command === 'string') return args.command.split('\n')[0].slice(0, 110);
    if (typeof args.path === 'string') return args.path;
    if (typeof args.filePath === 'string') return args.filePath;
    if (typeof args.query === 'string') return args.query;
    if (typeof args.pattern === 'string') return args.pattern;
    if (typeof args.prompt === 'string') return args.prompt.slice(0, 80);
    try { return JSON.stringify(args).slice(0, 90); } catch { return ''; }
  }

  function fillToolDetails(body, b, result) {
    const lbl = document.createElement('div'); lbl.className = 't-sec-label'; lbl.textContent = '参数';
    const pre = document.createElement('pre'); pre.className = 't-pre';
    try { pre.textContent = typeof b.arguments === 'string' ? b.arguments : JSON.stringify(b.arguments, null, 2); } catch { pre.textContent = String(b.arguments); }
    body.append(lbl, pre);
    if (result) {
      const l2 = document.createElement('div'); l2.className = 't-sec-label'; l2.textContent = result.isError ? '输出（出错）' : '输出';
      body.appendChild(l2);
      const txt = msgTextOnly(result).trim();
      if (txt) { const p2 = document.createElement('pre'); p2.className = 't-pre'; p2.textContent = txt.slice(0, 12000); body.appendChild(p2); }
      for (const src of msgImages(result)) body.appendChild(makeImg(src));
    }
  }

  function renderThinkingFold(text) {
    const th = document.createElement('details'); th.className = 'think-box';
    const s2 = document.createElement('summary');
    const a2 = document.createElement('span'); a2.className = 't-arrow'; a2.textContent = '▸';
    s2.append(a2, document.createTextNode('思考过程'));
    const tb = document.createElement('div'); tb.className = 'think-body'; tb.textContent = text;
    th.append(s2, tb);
    return th;
  }

  function renderToolGroup(tools, thinkingTexts, groupKey, wasOpen) {
    const det = document.createElement('details');
    det.className = 'tool-group';
    det.setAttribute('data-gkey', groupKey);
    if (wasOpen) det.open = true;
    const sum = document.createElement('summary');
    const ar = document.createElement('span'); ar.className = 't-arrow'; ar.textContent = '▸';
    const label = `已运行 ${tools.length} 条命令`;
    const txt = document.createElement('span'); txt.className = 'tg-title'; txt.textContent = label;
    sum.append(ar, txt);
    det.appendChild(sum);

    const inner = document.createElement('div'); inner.className = 'tg-inner';
    det.appendChild(inner);
    let filled = wasOpen;
    const fill = () => {
      if (filled) return;
      filled = true;
      if (thinkingTexts.length) {
        inner.appendChild(renderThinkingFold(thinkingTexts.join('\n\n')));
      }
      for (let idx = 0; idx < tools.length; idx++) {
        const { b, result } = tools[idx];
        const sub = document.createElement('details'); sub.className = 'tool-sub';
        const s = document.createElement('summary');
        const dot = document.createElement('span'); dot.className = 't-dot' + (result && result.isError ? ' err' : '');
        const nm = document.createElement('span'); nm.className = 't-name'; nm.textContent = b.name || 'tool';
        const sm = document.createElement('span'); sm.className = 't-sum'; sm.textContent = argSummary(b.name, b.arguments);
        const a = document.createElement('span'); a.className = 't-arrow'; a.textContent = '▸';
        s.append(dot, nm, sm, a);
        const bd = document.createElement('div'); bd.className = 't-body';
        let bfilled = false;
        sub.addEventListener('toggle', () => {
          if (sub.open && !bfilled) { bfilled = true; fillToolDetails(bd, b, result); }
        });
        sub.append(s, bd);
        inner.appendChild(sub);
      }
    };
    det._fill = fill;
    det.addEventListener('toggle', () => { if (det.open) fill(); });
    if (wasOpen) fill();
    return det;
  }

  function usageInfo(u) {
    if (!u) return null;
    const tokens = u.totalTokens || (u.input || 0) + (u.output || 0) + (u.cacheRead || 0) + (u.cacheWrite || 0);
    const cost = (u.cost && typeof u.cost.total === 'number') ? u.cost.total : (typeof u.cost === 'number' ? u.cost : 0);
    return { tokens, cost };
  }

  // Stitch contiguous older disk page items + latest RPC tail window (dedupe overlap).
  function overlapLen(a, b) {
    const os = a.map(x => JSON.stringify(x));
    const ts = b.map(x => JSON.stringify(x));
    const maxK = Math.min(a.length, b.length);
    for (let k = maxK; k >= 1; k--) {
      let ok = true;
      for (let i = 0; i < k; i++) {
        if (os[a.length - k + i] !== ts[i]) { ok = false; break; }
      }
      if (ok) return k;
    }
    return 0;
  }

  function scrollInstant(box, top) {
    try {
      box.scrollTo({ top, left: 0, behavior: 'instant' });
    } catch {
      const prev = box.style.scrollBehavior;
      box.style.scrollBehavior = 'auto';
      box.scrollTop = top;
      box.style.scrollBehavior = prev;
    }
  }

  function stitchMessages(older, tail) {
    const a = older || [], b = tail || [];
    if (!a.length) return b.slice();
    if (!b.length) return a.slice();
    const k = overlapLen(a, b);
    // No overlap -> history tail and live tail are disjoint with a gap; never concatenate across a gap.
    if (k === 0) return b.slice();
    return a.slice(0, a.length - k).concat(b);
  }

  function recomputeDisplayed() {
    const base = stitchMessages(state.historyItems, state.liveTail);
    state.messages = base.concat(state.pendingEcho || []);
  }

  function reconcilePendingEcho(allMsgs) {
    const pend = state.pendingEcho || [];
    if (!pend.length) return;
    const recentUsers = (allMsgs || []).filter(m => m && m.role === 'user').slice(-(pend.length + 12));
    const used = new Set();
    state.pendingEcho = pend.filter(e => {
      const t = msgTextOnly(e);
      for (let i = 0; i < recentUsers.length; i++) {
        if (used.has(i)) continue;
        if (msgTextOnly(recentUsers[i]) === t) { used.add(i); return false; }
      }
      return true;
    });
  }

  function applyAuthoritativeMessages(list) {
    state.liveTail = (list || []).slice(-30);
    reconcilePendingEcho(list || []);
    if (state.historyItems.length && state.liveTail.length && overlapLen(state.historyItems, state.liveTail) === 0 && !state.realignPending) {
      state.realignPending = true;
      const realignSid = state.sessionId;
      setTimeout(() => { state.realignPending = false; if (state.sessionId === realignSid) loadInitialDiskPage(realignSid); }, 250);
    }
    recomputeDisplayed();
    if (state.messages.length > 0 || (state.diskInitDone && !state.loadingOlder)) {
      state.historyLoading = false;
    }
    state.lastRenderSig = '';
    renderMessages();
    flashStatus(state.historyLoading ? '加载会话消息中…' : '');
  }

  // Pure-HTTP message pull: never depends on SSE delivery. Works even when公网 SSE stalls/drops.
  function fetchMessagesOverHttp(sid, forceRpc) {
    if (!sid || state.sessionId !== sid || state.httpPollInflight) return Promise.resolve();
    state.httpPollInflight = true;
    state.lastHttpPollAt = Date.now();
    const url = '/api/sessions/' + encodeURIComponent(sid) + '/messages?limit=30' + (forceRpc !== false ? '&rpc=1' : '');
    return api(url).then(page => {
      if (state.sessionId !== sid) return;
      if (page.model && typeof page.model === 'object') {
        state.currentModel = page.model;
        renderModelPill();
      }
      if (Array.isArray(page.messages) && page.messages.length) {
        state.rpcMsgDone = true;
        applyAuthoritativeMessages(page.messages);
      }
      // Authoritative busy flag via HTTP (independent of SSE agent_settled delivery): stop spinner/send button when done.
      if (typeof page.busy === 'boolean') {
        if (page.busy) {
          setStreaming(true);
        } else if (state.pendingEcho.length === 0) {
          setStreaming(false);
          if (state.historyLoading) { state.historyLoading = false; state.lastRenderSig = ''; renderMessages(); }
          if ((document.getElementById('statusline')?.textContent || '').includes('已发送')) flashStatus('');
        }
      }
    }).catch(() => {}).finally(() => { state.httpPollInflight = false; });
  }

  // Adaptive HTTP safety-net poller: fast while streaming / just sent, gentle when idle; only when tab visible.
  setInterval(() => {
    if (!state.sessionId || document.visibilityState !== 'visible') return;
    const now = Date.now();
    const recent = state.streaming || now - (state.lastSendAt || 0) < 25000 || (state.pendingEcho && state.pendingEcho.length > 0);
    const interval = recent ? 1500 : 7000;
    if (now - (state.lastHttpPollAt || 0) >= interval) {
      fetchMessagesOverHttp(state.sessionId, true);
    }
  }, 1000);

  async function loadInitialDiskPage(sid) {
    try {
      const page = await api('/api/sessions/' + encodeURIComponent(sid) + '/messages?limit=40');
      if (state.sessionId !== sid) return;
      const msgs = Array.isArray(page.messages) ? page.messages : [];
      state.historyItems = msgs;
      state.historyCursor = page.startOffset ?? null;
      state.historyHasMore = !!page.hasMore && msgs.length > 0;
      state.diskInitDone = true;
      recomputeDisplayed();
      if (state.messages.length > 0 || state.liveTail.length > 0) {
        state.historyLoading = false;
      } else {
        // Disk had 0 -> ask RPC once for authoritative messages (new session / unflushed file).
        requestMessages(true);
      }
      state.lastRenderSig = '';
      renderMessages();
      if (!state.historyLoading) {
        const box = $('msgs');
        scrollInstant(box, box.scrollHeight);
      }
      if (msgs.length || !state.historyLoading) flashStatus('');
    } catch {
      if (state.sessionId !== sid) return;
      state.diskInitDone = true;
      requestMessages(true);
      if (state.rpcMsgDone || state.liveTail.length > 0) {
        state.historyLoading = false;
        state.lastRenderSig = '';
        renderMessages();
      }
    }
  }

  async function loadOlderMessages() {
    if (state.loadingOlder || !state.historyHasMore || state.historyCursor == null || !state.sessionId) return;
    state.loadingOlder = true;
    // Do NOT re-render the whole list while starting: only update the pager button in place so
    // the DOM and current scrollTop stay completely untouched until new items are ready.
    const btn = document.getElementById('loadOlderBtn');
    if (btn) { btn.textContent = '正在加载更早的消息…'; btn.disabled = true; }
    const box = $('msgs');
    const oldTop = box.scrollTop, oldH = box.scrollHeight;
    const sid = state.sessionId;
    try {
      const page = await api('/api/sessions/' + encodeURIComponent(sid) + '/messages?before=' + encodeURIComponent(state.historyCursor) + '&limit=40');
      if (state.sessionId !== sid) return;
      const older = Array.isArray(page.messages) ? page.messages : [];
      if (older.length) {
        state.historyItems = older.concat(state.historyItems);
        state.historyCursor = page.startOffset;
      }
      state.historyHasMore = !!page.hasMore && older.length > 0;
      recomputeDisplayed();
      state.loadingOlder = false;
      state.lastRenderSig = '';
      renderMessages();
      scrollInstant(box, oldTop + (box.scrollHeight - oldH));
      return;
    } catch (e) {
      flashStatus('加载更早消息失败：' + (e.message || e), true);
    }
    state.loadingOlder = false;
    state.lastRenderSig = '';
    renderMessages();
  }

  function renderTopPager(box) {
    if (!state.historyHasMore && state.historyItems.length === 0) return;
    if (state.historyHasMore) {
      const wrap = document.createElement('div'); wrap.className = 'top-pager';
      const b = document.createElement('button');
      b.type = 'button'; b.className = 'top-pager-btn'; b.id = 'loadOlderBtn';
      b.textContent = state.loadingOlder ? '正在加载更早的消息…' : '↑ 加载更早的消息（40 条/页）';
      b.disabled = state.loadingOlder;
      b.onclick = () => loadOlderMessages();
      wrap.appendChild(b);
      const h = document.createElement('div'); h.className = 'top-pager-hint';
      h.textContent = '已加载 ' + state.messages.length + ' 条 · 分页加载不占满内存';
      wrap.appendChild(h);
      box.appendChild(wrap);
    } else if (state.historyItems.length > 0) {
      const wrap = document.createElement('div'); wrap.className = 'top-pager';
      const h = document.createElement('div'); h.className = 'top-pager-hint';
      h.textContent = '已显示全部历史记录（共 ' + state.messages.length + ' 条）';
      wrap.appendChild(h);
      box.appendChild(wrap);
    }
  }

  function renderMessages() {
    const box = $('msgs');
    const openGroups = new Set();
    box.querySelectorAll('details.tool-group[data-gkey]').forEach(d => { if (d.open) openGroups.add(d.getAttribute('data-gkey')); });

    // Split into user rows and assistant-turn groups (each run until next user message).
    const segments = [];
    let curTurn = null;
    for (const m of state.messages) {
      if (!m || !m.role || m.role === 'system') continue;
      if (m.role === 'user') {
        segments.push({ kind: 'user', msg: m });
        curTurn = { kind: 'turn', msgs: [] };
        segments.push(curTurn);
      } else {
        if (!curTurn) { curTurn = { kind: 'turn', msgs: [] }; segments.push(curTurn); }
        curTurn.msgs.push(m);
      }
    }

    const sigParts = [String(segments.length), String(state.messages.length), String(state.historyCursor || 0), String(state.historyHasMore), String(state.historyLoading), String(state.sessionId || '')];
    const lastM = state.messages[state.messages.length - 1];
    sigParts.push(lastM ? (typeof lastM.content === 'string' ? lastM.content.length : JSON.stringify(lastM.content || '').length) : 0, lastM?.timestamp || 0);
    const sig = sigParts.join(':');
    const nearBottom = box.scrollHeight - box.scrollTop - box.clientHeight < 200;
    if (sig === state.lastRenderSig) return;
    state.lastRenderSig = sig;

    box.textContent = '';
    renderTopPager(box);
    if (!segments.length) {
      if (state.historyLoading) {
        const card = document.createElement('div'); card.className = 'session-loading-card'; card.id = 'sessionLoadingCard';
        const ring = document.createElement('div'); ring.className = 'load-ring';
        const title = document.createElement('div'); title.className = 'session-loading-title'; title.textContent = '正在加载会话…';
        const sub = document.createElement('div'); sub.className = 'session-loading-sub';
        sub.textContent = '正在从远程同步最近的消息记录，请稍候';
        const sk = document.createElement('div'); sk.className = 'skel-wrap';
        [['left', ''], ['right', 'animation-delay:.2s'], ['left', 'width:64%;animation-delay:.4s']].forEach(([side, st]) => {
          const row = document.createElement('div'); row.className = 'skel-row ' + side;
          const bar = document.createElement('div'); bar.className = 'skel-bar ' + side;
          bar.style.cssText = st || '';
          row.appendChild(bar); sk.appendChild(row);
        });
        card.append(ring, title, sub, sk);
        box.appendChild(card);
        return;
      }
      const wrap = document.createElement('div'); wrap.className = 'empty-cta-wrap';
      const title = document.createElement('div'); title.className = 'empty-cta-title';
      title.textContent = state.sessionId ? '当前会话还没有对话内容' : '还没有选择会话';
      const sub = document.createElement('div'); sub.className = 'empty-cta-sub';
      sub.textContent = '可以直接在下方输入消息开始新对话，或者从最近的历史会话里挑一个继续聊：';
      const btns = document.createElement('div'); btns.className = 'empty-cta-btns';
      const b1 = document.createElement('button'); b1.type = 'button'; b1.className = 'empty-cta-btn primary';
      b1.textContent = '📂 选择 / 切换历史会话';
      b1.onclick = () => openSessionDrawer();
      const b2 = document.createElement('button'); b2.type = 'button'; b2.className = 'empty-cta-btn ghost';
      b2.textContent = '＋ 在当前项目新建会话';
      b2.onclick = async () => {
        state.userPicked = true;
        try {
          const cwd = state.sessionCwd || state.overview?.defaultCwd || '';
          const r = await api('/api/sessions', { method: 'POST', body: JSON.stringify({ cwd: cwd || undefined }) });
          openSession(r.sessionId, r.title, r.cwd);
          refreshOverview(200);
        } catch (e) { flashStatus('新建失败：' + (e.message || e), true); }
      };
      btns.append(b1, b2);
      wrap.append(title, sub, btns);
      box.appendChild(wrap);
      return;
    }

    let segIdx = 0;
    for (const seg of segments) {
      if (seg.kind === 'user') {
        const row = document.createElement('div'); row.className = 'msg-row user';
        const b = document.createElement('div'); b.className = 'bubble-user';
        const t = msgTextOnly(seg.msg).trim();
        if (t) { const el = document.createElement('div'); el.className = 'txt'; el.textContent = t; b.appendChild(el); }
        for (const src of msgImages(seg.msg)) b.appendChild(makeImg(src));
        row.appendChild(b);
        box.appendChild(row);
        segIdx++;
        continue;
      }
      // Assistant turn: merge thinking + tool steps into tool groups between text blocks.
      const msgs = seg.msgs;
      if (!msgs.length) { segIdx++; continue; }
      const resultsMap = {};
      for (const m of msgs) if (m.role === 'toolResult' && m.toolCallId) resultsMap[m.toolCallId] = m;

      const items = []; // { kind: 'group'|'text', tools:[], think:[], text:'' }
      let lastUsage = null, turnCost = 0;
      for (const m of msgs) {
        if (m.role === 'assistant') {
          if (m.usage) {
            lastUsage = usageInfo(m.usage);
            turnCost += (m.usage.cost && typeof m.usage.cost.total === 'number') ? m.usage.cost.total : (typeof m.usage.cost === 'number' ? m.usage.cost : 0);
          }
        }
      }

      const emitText = (txt) => {
        if (!txt || !txt.trim()) return;
        const prev = items[items.length - 1];
        if (prev && prev.kind === 'text') prev.text += '\n\n' + txt;
        else items.push({ kind: 'text', text: txt });
      };
      const emitToolActivity = (thinking, call) => {
        const prev = items[items.length - 1];
        if (prev && prev.kind === 'group') {
          if (thinking) prev.think.push(thinking);
          if (call) prev.tools.push(call);
        } else {
          items.push({ kind: 'group', tools: call ? [call] : [], think: thinking ? [thinking] : [] });
        }
      };

      for (const m of msgs) {
        if (m.role !== 'assistant') continue;
        const blocks = Array.isArray(m.content) ? m.content : [{ type: 'text', text: String(m.content || '') }];
        for (const b of blocks) {
          if (!b || typeof b !== 'object') continue;
          if (b.type === 'thinking' && b.thinking && b.thinking.trim()) emitToolActivity(b.thinking, null);
          else if (b.type === 'toolCall') emitToolActivity(null, { b, result: b.id ? resultsMap[b.id] : null });
          else if (b.type === 'text' && b.text) emitText(b.text);
        }
      }
      for (const m of msgs) {
        if (m.role === 'toolResult' && m.toolCallId) {
          const hasCall = msgs.some(x => x.role === 'assistant' && Array.isArray(x.content) && x.content.some(p => p && p.type === 'toolCall' && p.id === m.toolCallId));
          if (!hasCall) {
            items.push({ kind: 'group', tools: [{ b: { name: m.toolName || 'tool', arguments: {} }, result: m }], think: [] });
          }
        }
      }

      const container = document.createElement('div'); container.className = 'turn-block';
      items.forEach((it, idx) => {
        if (it.kind === 'group') {
          if (it.tools.length > 0) {
            const gkey = segIdx + '-' + idx;
            container.appendChild(renderToolGroup(it.tools, it.think, gkey, openGroups.has(gkey)));
          } else if (it.think.length > 0) {
            // Thinking-only segment: single slim fold, never a group box wrapping another 思考过程 box.
            container.appendChild(renderThinkingFold(it.think.join('\n\n')));
          }
        } else {
          container.appendChild(renderMarkdown(it.text));
        }
      });

      // Footer like client: copy icon + duration + tokens · $cost (only when cost/tokens known).
      if (lastUsage && (lastUsage.tokens > 0 || turnCost > 0)) {
        const foot = document.createElement('div'); foot.className = 'turn-foot';
        const cp = document.createElement('button'); cp.className = 'foot-copy'; cp.textContent = '⧉';
        cp.title = '复制回复';
        const allText = msgs.map(msgTextOnly).filter(Boolean).join('\n\n');
        cp.onclick = () => {
          const done = () => { cp.textContent = '✓'; setTimeout(() => { cp.textContent = '⧉'; }, 1200); };
          if (navigator.clipboard && window.isSecureContext) navigator.clipboard.writeText(allText).then(done).catch(done);
          else done();
        };
        const info = document.createElement('span'); info.className = 'foot-text';
        info.textContent = `${Math.round(lastUsage.tokens).toLocaleString('en-US')} tokens · $${turnCost.toFixed(4)}`;
        foot.append(cp, info);
        container.appendChild(foot);
      }
      box.appendChild(container);
      segIdx++;
    }
    if (nearBottom) scrollInstant(box, box.scrollHeight);
  }

  // ---------- Permission dock ----------
  function renderPerm() {
    const box = $('perm');
    box.textContent = '';
    const curQ = state.permsBySess.get(state.sessionId);
    const first = curQ ? curQ.values().next() : { done: true };
    if (first.done) { box.classList.remove('show'); return; }
    const req = first.value;
    box.classList.add('show');
    let titleText = req.title || req.method, detailText = '', metaBadges = '';
    if (typeof titleText === 'string' && titleText.includes('pi-rune:permission:v1')) {
      const parts = titleText.split('pi-rune:permission:v1');
      titleText = parts[0].trim() || titleText;
      try {
        const info = JSON.parse(parts.slice(1).join('pi-rune:permission:v1').trim());
        detailText = info.command || info.path || (typeof info.input === 'string' ? info.input : JSON.stringify(info.input || '', null, 2));
        const flags = [];
        if (info.outside) flags.push('⚠ 工作区外');
        if (info.sensitive) flags.push('⚠ 敏感位置');
        if (flags.length) metaBadges = flags.join('  ');
      } catch {}
    }
    const t = document.createElement('div'); t.className = 'ptitle'; t.textContent = titleText;
    box.appendChild(t);
    if (metaBadges) { const mb = document.createElement('div'); mb.style.cssText = 'color:#f87171;font-size:12px;margin-bottom:6px'; mb.textContent = metaBadges; box.appendChild(mb); }
    if (detailText) {
      const pre = document.createElement('pre');
      pre.style.cssText = 'font:12px/1.45 ui-monospace,monospace;background:#11141d;border:1px solid #303a52;border-radius:8px;padding:8px;margin:0 0 8px;max-height:130px;overflow:auto;white-space:pre-wrap;word-break:break-all;color:#e4e4e7';
      pre.textContent = detailText;
      box.appendChild(pre);
    }
    if (req.message) { const m = document.createElement('div'); m.className = 'pmsg'; m.textContent = req.message; box.appendChild(m); }

    const hint = document.createElement('div');
    hint.style.cssText = 'font-size:11px;color:#a1a1aa;margin:4px 0';
    hint.textContent = '🛡 防劫持：允许类需长按 0.7 秒确认；拒绝/取消单击立即生效';
    box.appendChild(hint);
    const btns = document.createElement('div'); btns.className = 'pbtns';
    const replySid = state.sessionId;
    const sendReply = (payload) => {
      const all = btns.querySelectorAll('button'); all.forEach(b => b.disabled = true);
      api('/api/sessions/' + encodeURIComponent(replySid) + '/reply', {
        method: 'POST',
        body: JSON.stringify({ id: req.id, ...payload }),
      }).then(() => {
        const m = state.permsBySess.get(replySid);
        if (m) m.delete(req.id);
        if (state.sessionId === replySid) renderPerm();
        updatePermBanner();
        updatePermBadgeLive(replySid);
      }).catch(err => {
        all.forEach(b => b.disabled = false);
        flashStatus('回复失败：' + err.message, true);
      });
    };
    if (req.method === 'select') {
      (req.options || []).forEach((opt, idx) => {
        const b = document.createElement('button');
        b.className = idx === 0 ? 'primary' : '';
        const isDeny = isDenyOption(opt);
        if (isDeny) b.style.borderColor = '#7f1d1d';
        b.textContent = opt;
        if (isDeny) b.onclick = (ev) => { if (ev.isTrusted) sendReply({ value: opt }); };
        else bindHoldConfirm(b, () => sendReply({ value: opt }));
        btns.appendChild(b);
      });
    } else if (req.method === 'confirm') {
      const yes = document.createElement('button'); yes.className = 'primary'; yes.textContent = '允许';
      bindHoldConfirm(yes, () => sendReply({ confirmed: true }));
      const no = document.createElement('button'); no.textContent = '拒绝';
      no.onclick = (ev) => { if (ev.isTrusted) sendReply({ confirmed: false }); };
      btns.append(yes, no);
    } else {
      const inp = document.createElement('input');
      inp.style.cssText = 'width:100%;padding:9px;border-radius:8px;border:1px solid var(--border);background:#111;color:var(--text);font-size:15px';
      inp.placeholder = req.placeholder || '输入内容';
      inp.value = req.prefill || '';
      box.appendChild(inp);
      const ok = document.createElement('button'); ok.className = 'primary'; ok.textContent = '提交';
      ok.onclick = (ev) => { if (ev.isTrusted && !isEmbeddedOrHidden()) sendReply({ value: inp.value }); };
      btns.appendChild(ok);
    }
    const hasDeny = req.method === 'select' && (req.options || []).some(o => /拒绝|Block/i.test(o));
    if (!hasDeny) {
      const cancel = document.createElement('button'); cancel.textContent = '取消';
      cancel.onclick = (ev) => { if (ev.isTrusted) sendReply({ cancelled: true }); };
      btns.appendChild(cancel);
    }
    box.appendChild(btns);
  }

  // ---------- Slash & @ suggestions ----------
  function hideSuggest() {
    state.sug.show = false;
    state.sug.type = null;
    $('suggest').classList.remove('show');
  }

  function updateSuggest() {
    const pos = input.selectionStart == null ? input.value.length : input.selectionStart;
    const before = input.value.slice(0, pos);
    if (state.sug.dismissed === input.value) { hideSuggest(); return; }
    const slash = /^\/([^\s]*)$/.exec(before);
    if (slash) {
      const q = slash[1].toLowerCase();
      const pool = state.commands.length ? state.commands : BUILTIN_CMDS;
      const scored = [];
      for (const c of pool) {
        if (!c || !c.name) continue;
        const nl = c.name.toLowerCase(), dl = (c.description || '').toLowerCase();
        const rank = !q ? 3 : nl.startsWith(q) ? 0 : nl.includes(q) ? 1 : dl.includes(q) ? 2 : -1;
        if (rank >= 0) scored.push({ rank, c });
      }
      scored.sort((a, b) => a.rank - b.rank || a.c.name.length - b.c.name.length);
      const items = scored.slice(0, 8).map(x => ({ label: '/' + x.c.name, sub: x.c.description || '', insert: '/' + x.c.name + ' ' }));
      showSuggestBox('slash', items, 0, pos);
      return;
    }
    const at = /(?:^|[\s\n])@([^\s@]*)$/.exec(before);
    if (at) {
      const q = at[1];
      const start = pos - q.length - 1;
      state.sug.type = 'files-loading';
      state.sug.start = start;
      state.sug.end = pos;
      const seq = ++state.fileReqSeq;
      const cwd = state.sessionCwd || state.overview?.defaultCwd || '';
      if (!cwd) { hideSuggest(); return; }
      fetch('/api/files?cwd=' + encodeURIComponent(cwd) + '&q=' + encodeURIComponent(q), { credentials: 'same-origin' })
        .then(r => r.json())
        .then(data => {
          if (seq !== state.fileReqSeq) return;
          const curPos = input.selectionStart == null ? input.value.length : input.selectionStart;
          const curBefore = input.value.slice(0, curPos);
          const curAt = /(?:^|[\s\n])@([^\s@]*)$/.exec(curBefore);
          if (!curAt || curBefore.slice(0, curPos - curAt[1].length - 1) !== before.slice(0, start)) return;
          const items = (data.files || []).map(f => ({
            label: f.name,
            sub: f.dir ? (f.isImage ? '[图片] ' : '') + f.dir : (f.isImage ? '[图片] 根目录' : '根目录'),
            badge: f.isImage,
            insert: '@' + (f.path.includes(' ') ? '`' + f.path + '`' : f.path) + ' ',
            extTag: (f.name.split('.').pop() || '').slice(0, 3).toLowerCase(),
          }));
          showSuggestBox('files', items, start, curPos);
        })
        .catch(() => {});
      return;
    }
    hideSuggest();
  }

  function showSuggestBox(type, items, start, end) {
    if (!items.length) { hideSuggest(); return; }
    state.sug.show = true;
    state.sug.type = type;
    state.sug.items = items;
    state.sug.start = start;
    state.sug.end = end;
    state.sug.index = Math.min(state.sug.index, items.length - 1);
    renderSuggest();
  }

  function renderSuggest() {
    const box = $('suggest');
    if (!state.sug.show) { box.classList.remove('show'); return; }
    box.classList.add('show');
    box.textContent = '';
    const head = document.createElement('div'); head.className = 's-head';
    const ht = document.createElement('span'); ht.textContent = state.sug.type === 'files' ? '文件引用 (@)' : '命令 (/)';
    const hc = document.createElement('span'); hc.className = 'cnt'; hc.textContent = String(state.sug.items.length);
    head.append(ht, hc);
    box.appendChild(head);
    state.sug.items.forEach((it, idx) => {
      const row = document.createElement('div');
      row.className = 'srow' + (idx === state.sug.index ? ' active' : '');
      const ic = document.createElement('div');
      ic.className = 's-icon' + (state.sug.type === 'files' ? (it.badge ? ' img' : '') : ' cmd');
      ic.textContent = state.sug.type === 'files' ? (it.badge ? 'IMG' : it.extTag || '·') : '/';
      const main = document.createElement('div'); main.className = 's-main';
      const st = document.createElement('span'); st.className = 'st'; st.textContent = it.label;
      const sd = document.createElement('span'); sd.className = 'sd'; sd.textContent = it.sub || '';
      main.append(st, sd);
      row.append(ic, main);
      row.onmousedown = (e) => e.preventDefault();
      row.ontouchstart = (e) => { e.preventDefault(); applySuggestion(idx); };
      row.onclick = () => applySuggestion(idx);
      box.appendChild(row);
      if (idx === state.sug.index) row.scrollIntoView({ block: 'nearest' });
    });
  }

  function applySuggestion(idx) {
    const it = state.sug.items[idx == null ? state.sug.index : idx];
    if (!it) return;
    const start = state.sug.start, end = input.selectionStart == null ? state.sug.end : input.selectionStart;
    const val = input.value;
    input.value = val.slice(0, start) + it.insert + val.slice(end);
    const caret = start + it.insert.length;
    input.focus();
    try { input.setSelectionRange(caret, caret); } catch {}
    state.sug.dismissed = '';
    hideSuggest();
    autoGrow();
  }

  let fileDebounce = null;
  input.addEventListener('input', () => {
    state.sug.dismissed = '';
    autoGrow();
    clearTimeout(fileDebounce);
    fileDebounce = setTimeout(updateSuggest, 90);
  });
  input.addEventListener('click', () => { state.sug.dismissed = ''; updateSuggest(); });
  input.addEventListener('keyup', (e) => {
    if (!['ArrowUp', 'ArrowDown', 'Enter', 'Escape'].includes(e.key)) {
      state.sug.dismissed = '';
      updateSuggest();
    }
  });

  input.addEventListener('keydown', (e) => {
    if (state.sug.show && state.sug.items.length) {
      if (e.key === 'ArrowDown') { e.preventDefault(); state.sug.index = (state.sug.index + 1) % state.sug.items.length; renderSuggest(); return; }
      if (e.key === 'ArrowUp') { e.preventDefault(); state.sug.index = (state.sug.index - 1 + state.sug.items.length) % state.sug.items.length; renderSuggest(); return; }
      if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); applySuggestion(state.sug.index); return; }
      if (e.key === 'Escape') { e.preventDefault(); state.sug.dismissed = input.value; hideSuggest(); return; }
    }
    if (e.key === 'Enter' && !e.shiftKey) { e.preventDefault(); submitInput(); }
  });

  function autoGrow() {
    input.style.height = 'auto';
    input.style.height = Math.min(130, input.scrollHeight) + 'px';
  }

  // ---------- Image attachments ----------
  function renderAttachments() {
    const bar = $('attbar');
    bar.textContent = '';
    bar.classList.toggle('show', state.attachments.length > 0);
    state.attachments.forEach((a, i) => {
      const w = document.createElement('div'); w.className = 'att';
      const img = document.createElement('img'); img.src = a.preview;
      const del = document.createElement('div'); del.className = 'del'; del.textContent = '×';
      del.onclick = () => { state.attachments.splice(i, 1); renderAttachments(); };
      w.append(img, del);
      bar.appendChild(w);
    });
  }

  function readAsDataURL(file) {
    return new Promise((resolve, reject) => {
      const r = new FileReader();
      r.onload = () => resolve(r.result);
      r.onerror = reject;
      r.readAsDataURL(file);
    });
  }

  async function compressImage(file) {
    const raw = await readAsDataURL(file);
    if (file.type === 'image/gif') {
      return { preview: raw, content: { type: 'image', data: raw.split(',')[1] || '', mimeType: file.type || 'image/gif' } };
    }
    const img = await new Promise((res, rej) => { const im = new Image(); im.onload = () => res(im); im.onerror = rej; im.src = raw; });
    const maxDim = 1568;
    const scale = Math.min(1, maxDim / Math.max(img.width || 1, img.height || 1));
    const w = Math.max(1, Math.round(img.width * scale)), h = Math.max(1, Math.round(img.height * scale));
    const canvas = document.createElement('canvas');
    canvas.width = w; canvas.height = h;
    const ctx = canvas.getContext('2d');
    ctx.drawImage(img, 0, 0, w, h);
    const out = canvas.toDataURL('image/jpeg', 0.85);
    return { preview: out, content: { type: 'image', data: out.split(',')[1] || '', mimeType: 'image/jpeg' } };
  }

  $('imgBtn').onclick = () => $('filePick').click();
  $('filePick').addEventListener('change', async (e) => {
    const files = Array.from(e.target.files || []);
    for (const f of files) {
      if (state.attachments.length >= 6) { flashStatus('每条消息最多 6 张图片', true); break; }
      if (!f.type.startsWith('image/')) continue;
      try { state.attachments.push(await compressImage(f)); } catch (err) { flashStatus('图片读取失败：' + err, true); }
    }
    e.target.value = '';
    renderAttachments();
    input.focus();
  });

  function modelDisplayName(m) {
    if (!m) return '选择模型';
    return m.name || m.id || '选择模型';
  }

  function formatCtxWindow(n) {
    const v = Number(n || 0);
    if (v >= 1000000) return (v / 1000000).toFixed(v % 1000000 === 0 ? 0 : 1) + 'M ctx';
    if (v >= 1000) return Math.round(v / 1000) + 'K ctx';
    return v ? v + ' ctx' : '';
  }

  function renderModelPill() {
    const el = $('modelPillLabel');
    if (el) el.textContent = modelDisplayName(state.currentModel);
  }

  function openModelModal() {
    if (!state.sessionId) { flashStatus('请先选择一个会话再切换模型', true); return; }
    state.modelModalOpen = true;
    $('modelModal').classList.remove('hidden');
    $('modelCurHint').textContent = '当前模型：' + (state.currentModel ? modelDisplayName(state.currentModel) : '读取中…');
    $('modelFoot').textContent = '选择后应用到当前会话';
    renderModelList();
    loadModelsList();
  }

  function closeModelModal() {
    state.modelModalOpen = false;
    $('modelModal').classList.add('hidden');
  }

  function prefillModelPill(sid) {
    api('/api/sessions/' + encodeURIComponent(sid) + '/models').then(r => {
      if (state.sessionId !== sid || state.modelModalOpen) return;
      if (Array.isArray(r.models) && r.models.length) state.models = r.models;
      if (r.currentModel && typeof r.currentModel === 'object') {
        state.currentModel = r.currentModel;
        renderModelPill();
      }
    }).catch(() => {});
  }

  async function loadModelsList() {
    if (state.modelLoading || !state.sessionId) return;
    state.modelLoading = true;
    state.modelsErr = '';
    const sid = state.sessionId;
    renderModelList();
    try {
      const r = await api('/api/sessions/' + encodeURIComponent(sid) + '/models');
      if (state.sessionId !== sid) return;
      if (Array.isArray(r.models)) state.models = r.models;
      if (r.currentModel && typeof r.currentModel === 'object') {
        state.currentModel = r.currentModel;
        renderModelPill();
        $('modelCurHint').textContent = '当前模型：' + modelDisplayName(state.currentModel);
      }
      state.modelLoading = false;
      renderModelList();
    } catch (e) {
      state.modelLoading = false;
      state.modelsErr = '获取模型列表失败：' + (e.message || e) + '（点此重试）';
      renderModelList();
    }
  }

  function renderModelList() {
    const box = $('modelList');
    if (!box) return;
    const q = ($('modelSearch').value || '').trim().toLowerCase();
    const all = Array.isArray(state.models) ? state.models : [];
    const items = all.filter(m => {
      if (!m) return false;
      if (!q) return true;
      return [m.name, m.id, m.provider].filter(Boolean).join(' ').toLowerCase().includes(q);
    });
    // Idempotent guard: never destroy & recreate row nodes unless displayed data actually changed
    // (prevents nodes disappearing under the user's finger when background get_state arrives).
    const curId = state.currentModel ? state.currentModel.id : '';
    const sig = JSON.stringify([q, items.map(m => m.id), curId, state.modelSwitching, state.modelsErr, state.modelLoading, items.length]);
    if (sig === state.lastModelListSig) return;
    state.lastModelListSig = sig;
    box.textContent = '';

    if (!items.length) {
      const d = document.createElement('div');
      d.className = 'm-empty';
      d.style.cssText = 'padding:18px 8px;text-align:center;color:var(--muted);font-size:13px;cursor:pointer';
      d.textContent = state.modelsErr || (state.modelLoading ? '正在获取可用模型列表…' : (q ? '没有匹配的模型' : '暂无已配置模型，点击重试加载'));
      if (state.modelsErr || !state.modelLoading) d.onclick = () => loadModelsList();
      box.appendChild(d);
      return;
    }

    for (const m of items) {
      const isCur = state.currentModel && state.currentModel.id === m.id && (!state.currentModel.provider || !m.provider || state.currentModel.provider === m.provider);
      const isSw = state.modelSwitching === m.id;
      const rowEl = document.createElement('div');
      rowEl.className = 'm-row' + (isCur ? ' cur' : '') + (isSw ? ' switching' : '');
      rowEl.setAttribute('data-model-id', m.id || '');
      const main = document.createElement('div'); main.className = 'm-row-main';
      const nm = document.createElement('div'); nm.className = 'm-row-name';
      nm.textContent = modelDisplayName(m) + (m.reasoning ? '  🧠' : '');
      const sub = document.createElement('div'); sub.className = 'm-row-sub';
      const ctx = formatCtxWindow(m.contextWindow);
      sub.textContent = [m.provider, m.id !== m.name ? m.id : '', ctx].filter(Boolean).join(' · ');
      main.append(nm, sub);
      const chk = document.createElement('div'); chk.className = 'm-row-check';
      chk.textContent = isSw ? '…' : (isCur ? '✓' : '');
      rowEl.append(main, chk);
      rowEl.onclick = () => chooseModel(m);
      box.appendChild(rowEl);
    }
  }

  async function chooseModel(m) {
    if (state.modelSwitching || !m || !m.id || !state.sessionId) return;
    const sid = state.sessionId;
    const prevModel = state.currentModel;
    state.modelSwitching = m.id;
    $('modelFoot').textContent = '正在切换到 ' + modelDisplayName(m) + '…';
    renderModelList();
    try {
      const r = await api('/api/sessions/' + encodeURIComponent(sid) + '/set-model', {
        method: 'POST',
        body: JSON.stringify({ provider: m.provider || (prevModel && prevModel.provider) || '', modelId: m.id }),
      });
      state.modelSwitching = false;
      state.currentModel = (r.model && typeof r.model === 'object') ? r.model : { id: m.id, name: m.name || m.id, provider: m.provider };
      renderModelPill();
      closeModelModal();
      flashStatus('已切换模型：' + modelDisplayName(state.currentModel));
      // Sync live tail & state (also refreshes context window / thinking settings downstream).
      fetchMessagesOverHttp(sid, true);
      sendCommand({ type: 'get_state' }, 'livestate').catch(() => {});
    } catch (e) {
      state.modelSwitching = false;
      $('modelFoot').textContent = '切换失败：' + (e.message || e) + '（可换其他模型或重试）';
      renderModelList();
      flashStatus('切换模型失败：' + (e.message || e), true);
    }
  }

  $('modelPill').onclick = openModelModal;
  $('modelCloseBtn').onclick = closeModelModal;
  $('modelModal').onclick = (ev) => { if (ev.target === $('modelModal')) closeModelModal(); };
  $('modelSearch').addEventListener('input', renderModelList);
  document.addEventListener('keydown', (ev) => {
    if (ev.key !== 'Escape') return;
    if (state.modelModalOpen) { closeModelModal(); ev.preventDefault(); }
    if (!$('secGuide').classList.contains('hidden')) { $('secGuide').classList.add('hidden'); ev.preventDefault(); }
  });

  function setSendBusy(b) {
    const btn = $('sendBtn');
    if (!btn) return;
    btn.disabled = !!b;
    btn.style.opacity = b ? '0.6' : '';
  }

  async function submitInput() {
    if (state.sendingPrompt) return; // synchronous double/triple-click lock
    const text = input.value.trim();
    if (!text && !state.attachments.length) return;
    if (state.sug.show) { applySuggestion(state.sug.index); return; }

    state.sendingPrompt = true;
    setSendBusy(true);
    try {
      if (!state.sessionId) {
        try {
          const cwd = $('newCwd').value.trim() || state.overview?.defaultCwd || '';
          const r = await api('/api/sessions', { method: 'POST', body: JSON.stringify({ cwd }) });
          openSession(r.sessionId, r.title, r.cwd);
        } catch (e) { flashStatus('无法创建会话：' + e.message, true); return; }
      }
      const targetSid = state.sessionId;
      const msgTextOut = text || '请查看并分析这张图片';
      const echoAttachments = state.attachments.map(a => a.content);
      const cmd = { type: 'prompt', message: msgTextOut };
      if (state.streaming) cmd.streamingBehavior = 'steer';
      if (echoAttachments.length) cmd.images = echoAttachments;

      // Clear composer SYNCHRONOUSLY before network POST (zero input lag on public HTTPS).
      input.value = '';
      autoGrow();
      state.attachments = [];
      renderAttachments();
      hideSuggest();

      // Optimistic local user bubble shown at 0ms without waiting for SSE.
      const echoMsg = { role: 'user', content: [{ type: 'text', text: msgTextOut }], timestamp: Date.now(), _echo: true };
      if (echoAttachments.length) {
        echoMsg.content = echoMsg.content.concat(echoAttachments);
      }
      state.pendingEcho.push(echoMsg);
      state.lastSendAt = Date.now();
      state.historyLoading = false;
      recomputeDisplayed();
      state.lastRenderSig = '';
      renderMessages();
      scrollInstant($('msgs'), $('msgs').scrollHeight);
      setStreaming(true);
      flashStatus('已发送，正在拉取回复…');

      try {
        // Use captured targetSid so switching session mid-flight never misroutes the prompt.
        await api('/api/sessions/' + encodeURIComponent(targetSid) + '/command', {
          method: 'POST',
          body: JSON.stringify({ tag: 'prompt', command: cmd }),
        });
        // HTTP direct pulls (independent of SSE) so公网 even with flaky SSE gets prompt ack & reply quickly.
        setTimeout(() => fetchMessagesOverHttp(targetSid, true), 200);
        setTimeout(() => fetchMessagesOverHttp(targetSid, true), 1000);
        setTimeout(() => fetchMessagesOverHttp(targetSid, true), 2500);
      } catch (e) {
        // Send failed: roll back optimistic echo and restore user's draft text so nothing is lost.
        const idx = state.pendingEcho.lastIndexOf(echoMsg);
        if (idx >= 0) state.pendingEcho.splice(idx, 1);
        if (!input.value) { input.value = text; autoGrow(); }
        recomputeDisplayed();
        state.lastRenderSig = '';
        renderMessages();
        flashStatus('发送失败，已退回输入框：' + e.message, true);
      }
    } finally {
      state.sendingPrompt = false;
      setSendBusy(false);
    }
  }

  $('sendBtn').onclick = submitInput;
  $('stopBtn').onclick = () => { sendCommand({ type: 'abort' }, 'abort').catch(() => {}); };
  $('syncBtn').onclick = () => { fetchMessagesOverHttp(state.sessionId, true); loadInitialDiskPage(state.sessionId); refreshOverview(200); };

  function updateSecurityBar(badge) {
    const isHttps = location.protocol === 'https:';
    const sp = $('secProto');
    sp.textContent = isHttps ? '🔒 HTTPS 加密' : '⚠ HTTP 明文';
    sp.title = isHttps ? 'HTTPS 加密链路' : 'HTTP 明文仅限可信局域网，外出建议用 HTTPS 隧道';
    sp.className = isHttps ? 'sec-ok' : 'sec-warn';
    if (badge) $('secBadge').textContent = '🛡 防伪盾 ' + badge;
  }
  $('secProto').addEventListener('click', () => toggleSecGuide(true));
  function toggleSecGuide(forceOpen) {
    const g = $('secGuide');
    const bodyEl = $('secGuideBody');
    const willOpen = forceOpen !== undefined ? forceOpen : g.classList.contains('hidden');
    if (!willOpen) { g.classList.add('hidden'); return; }
    if (bodyEl.childElementCount === 0) {
      bodyEl.innerHTML = ''
        + '1. <b>核对防伪盾</b>：本行「🛡 防伪盾」后的图案+4位字符，必须与电脑「设置 → 安全 → 远程访问」卡片里显示的完全一致。不一致说明连到了假冒服务器，立即关掉页面。<br>'
        + '2. <b>不可信 Wi-Fi 不用 HTTP</b>：CSP 能防外部脚本注入，但防不了 Wi-Fi 中间人篡改 HTTP 明文网页本身。外出或公共 Wi-Fi 只点电脑右键地球菜单里的<b>公网隧道 HTTPS 链接</b>（或用 Tailscale 私网）。<br>'
        + '3. <b>查安卓悬浮窗与无障碍</b>：安卓「设置 → 应用 → 特殊应用权限 → 显示在其他应用上层」和「无障碍」里，关掉所有不信任 App 的权限——木马常靠这两样盖假「允许」按钮或模拟点击。<br>'
        + '4. <b>查 iOS 描述文件与根证书</b>：iPhone 打开「设置 → 通用 → VPN与设备管理」，删掉来路不明的配置描述文件（恶意根证书能让攻击者解密 HTTPS 流量）。<br>'
        + '5. <b>不装来路不明的远程 APK</b>：直接用手机自带浏览器打开配对链接，「添加到主屏幕」即可。Chrome/Safari 保持最新。<br>'
        + '6. <b>令牌即权限</b>：配对链接不要发到微信群/QQ群留存，不要扫陌生人给的二维码；怀疑泄露立即回电脑点「重新生成令牌」，所有已登录设备 Cookie 立即失效。';
    }
    g.classList.remove('hidden');
  }
  $('secHelpBtn').addEventListener('click', () => toggleSecGuide());
  $('secGuideClose').addEventListener('click', () => toggleSecGuide(false));
  $('secGuide').addEventListener('click', (ev) => { if (ev.target === $('secGuide')) toggleSecGuide(false); });

  // Pairing fragment (#token=...) never leaves the browser over HTTP.
  const hashMatch = location.hash.match(/token=([^&]+)/);
  if (hashMatch) {
    const fragToken = decodeURIComponent(hashMatch[1]);
    // Wipe URL fragment synchronously BEFORE any async network request (zero exposure window in screenshots/history).
    try { history.replaceState(null, '', location.pathname); } catch {}
    updateSecurityBar(null);
    api('/api/login', { method: 'POST', body: JSON.stringify({ token: fragToken }) })
      .then(() => {
        try { history.replaceState(null, '', location.pathname); } catch {}
        $('login').classList.add('hidden');
        boot();
      })
      .catch(() => showLogin());
  } else {
    boot();
  }
})();
