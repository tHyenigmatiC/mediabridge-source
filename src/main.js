import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { readText, writeText } from '@tauri-apps/plugin-clipboard-manager';

// ===== STATE =====
let currentStreams = null;
let currentCookies = '';
let selectedProfile = null;
let currentFileId = null;
let queue = [];
let history = [];
let appStats = { downloaded_total: 0, queue_active: 0, queue_paused: false };
let settings = {};

// ===== DOM REFS =====
const views = {
  download: document.getElementById('view-download'),
  queue: document.getElementById('view-queue'),
  history: document.getElementById('view-history'),
  settings: document.getElementById('view-settings'),
};

const navBtns = document.querySelectorAll('.nav-btn');

// ===== NAVIGATION =====
navBtns.forEach(btn => {
  btn.addEventListener('click', () => {
    const viewName = btn.dataset.view;
    switchView(viewName);
  });
});

function switchView(name) {
  Object.values(views).forEach(v => v.classList.remove('active'));
  views[name].classList.add('active');
  
  navBtns.forEach(b => b.classList.remove('active'));
  document.querySelector(`[data-view="${name}"]`).classList.add('active');
  
  if (name === 'queue') renderQueue();
  if (name === 'history') renderHistory();
  if (name === 'settings') loadSettings();
}

// ===== TOASTS =====
function toast(message, type = 'info') {
  const container = document.getElementById('toast-container');
  const el = document.createElement('div');
  el.className = `toast ${type}`;
  el.textContent = message;
  container.appendChild(el);
  
  setTimeout(() => el.remove(), 4000);
}

// ===== DROP ZONE =====
const dropZone = document.getElementById('drop-zone');

['dragenter', 'dragover', 'dragleave', 'drop'].forEach(eventName => {
  dropZone.addEventListener(eventName, preventDefaults, false);
});

function preventDefaults(e) {
  e.preventDefault();
  e.stopPropagation();
}

['dragenter', 'dragover'].forEach(eventName => {
  dropZone.addEventListener(eventName, () => dropZone.classList.add('drag-over'), false);
});

['dragleave', 'drop'].forEach(eventName => {
  dropZone.addEventListener(eventName, () => dropZone.classList.remove('drag-over'), false);
});

dropZone.addEventListener('drop', handleDrop, false);

function handleDrop(e) {
  const dt = e.dataTransfer;
  const text = dt.getData('text');
  
  if (text.includes('drive.google.com')) {
    document.getElementById('drive-url').value = text;
    toast('Link detected! Click Analyze Media', 'success');
  } else {
    toast('Not a Google Drive link', 'error');
  }
}

dropZone.addEventListener('click', () => {
  document.getElementById('drive-url').focus();
});

// ===== PASTE BUTTON =====
async function readClipboardText() {
  try {
    return await readText();
  } catch (pluginError) {
    if (navigator.clipboard?.readText) {
      return await navigator.clipboard.readText();
    }
    throw pluginError;
  }
}

document.getElementById('paste-btn').addEventListener('click', async () => {
  try {
    const text = (await readClipboardText())?.trim();
    if (!text) {
      toast('Clipboard is empty', 'warning');
      return;
    }
    if (text.includes('drive.google.com')) {
      document.getElementById('drive-url').value = text;
      toast('Pasted from clipboard', 'success');
    } else {
      toast('Clipboard does not contain a Drive link', 'warning');
    }
  } catch (e) {
    console.error('Clipboard read failed:', e);
    toast('Could not read clipboard. Paste with Ctrl+V instead.', 'error');
  }
});

// ===== DETECT STREAMS =====
const detectBtn = document.getElementById('detect-btn');

detectBtn.addEventListener('click', async () => {
  const url = document.getElementById('drive-url').value.trim();
  
  if (!url || !url.includes('drive.google.com')) {
    toast('Please enter a valid Google Drive URL', 'error');
    return;
  }

  currentFileId = extractFileId(url);
  
  // Reset UI
  document.getElementById('preview-section').classList.add('hidden');
  document.getElementById('add-queue-btn').classList.add('hidden');
  document.getElementById('download-now-btn').classList.add('hidden');
  
  detectBtn.disabled = true;
  detectBtn.querySelector('.spinner').classList.remove('hidden');
  detectBtn.querySelector('.text').textContent = 'Analyzing...';

  try {
    const profiles = await invoke('detect_profiles');
    
    if (profiles.length === 0) {
      toast('No Chrome profiles found', 'error');
      return;
    }

    const defaultProfile = getDefaultProfile(profiles);
    if (defaultProfile) {
      selectedProfile = defaultProfile;
      await startCapture(url, defaultProfile);
      return;
    }

    renderProfiles(profiles, url);
  } catch (err) {
    toast(`Error: ${err}`, 'error');
  } finally {
    detectBtn.disabled = false;
    detectBtn.querySelector('.spinner').classList.add('hidden');
    detectBtn.querySelector('.text').textContent = 'Analyze Media';
  }
});

function extractFileId(url) {
  const match = url.match(/\/d\/([^/]+)/) || url.match(/id=([^&]+)/);
  return match ? match[1] : null;
}

function getDefaultProfile(profiles) {
  const defaultName = settings.default_profile;
  if (!defaultName) {
    return null;
  }

  const profile = profiles.find((item) => item.name === defaultName);
  if (!profile) {
    toast(`Default profile "${defaultName}" not found. Please select a profile.`, 'warning');
    return null;
  }

  return profile;
}

function renderProfiles(profiles, driveUrl) {
  const container = document.getElementById('profiles-list');
  container.innerHTML = '';
  const defaultName = settings.default_profile;
  
  profiles.forEach(profile => {
    const card = document.createElement('div');
    card.className = 'profile-card';
    if (profile.name === defaultName) {
      card.classList.add('selected');
    }
    card.innerHTML = `
      <div class="profile-name">${profile.name}</div>
      <div class="profile-email">${profile.emails.join(', ')}</div>
    `;
    
    card.addEventListener('click', () => {
      document.querySelectorAll('.profile-card').forEach(c => c.classList.remove('selected'));
      card.classList.add('selected');
      selectedProfile = profile;
      startCapture(driveUrl, profile);
    });
    
    container.appendChild(card);
  });

  document.getElementById('profile-section').classList.remove('hidden');
}

// ===== CAPTURE STREAMS =====
async function startCapture(url, profile) {
  document.getElementById('profile-section').classList.add('hidden');
  document.getElementById('preview-section').classList.remove('hidden');
  
  document.getElementById('audio-status').textContent = 'Analyzing...';
  document.getElementById('video-status').textContent = 'Analyzing...';
  document.getElementById('capture-progress').classList.remove('hidden');

  try {
    const streams = await invoke('media_probe', {
      driveUrl: url,
      profilePath: profile.path,
    });

    currentStreams = streams;
    currentCookies = streams.cookies || '';
    
    document.getElementById('audio-status').textContent = streams.audio
      ? `Ready ✓${streams.audio_label ? ` (${streams.audio_label})` : ''}`
      : 'Failed ✗';
    document.getElementById('audio-status').className = streams.audio ? 'stream-status ready' : 'stream-status error';
    
    document.getElementById('video-status').textContent = streams.video
      ? `Ready ✓${streams.video_label ? ` (${streams.video_label})` : ''}`
      : 'Failed ✗';
    document.getElementById('video-status').className = streams.video ? 'stream-status ready' : 'stream-status error';

    if (streams.audio && streams.video) {
      document.getElementById('add-queue-btn').classList.remove('hidden');
      document.getElementById('download-now-btn').classList.remove('hidden');
      toast('Media analyzed successfully!', 'success');
    } else {
      toast('Failed to analyze media', 'error');
    }
  } catch (err) {
    toast(`Capture failed: ${err}`, 'error');
    document.getElementById('audio-status').textContent = 'Error';
    document.getElementById('video-status').textContent = 'Error';
  }
}

// Progress listener
listen('capture-progress', (event) => {
  const p = event.payload;
  document.getElementById('capture-fill').style.width = `${p.progress}%`;
  document.getElementById('capture-text').textContent = p.message;
});

// ===== ADD TO QUEUE =====
function resetDownloadView() {
  currentStreams = null;
  currentCookies = '';
  currentFileId = null;
  selectedProfile = null;

  document.getElementById('drive-url').value = '';
  document.getElementById('profile-section').classList.add('hidden');
  document.getElementById('profiles-list').innerHTML = '';
  document.getElementById('preview-section').classList.add('hidden');
  document.getElementById('add-queue-btn').classList.add('hidden');
  document.getElementById('download-now-btn').classList.add('hidden');
  document.getElementById('capture-progress').classList.add('hidden');
  document.getElementById('capture-fill').style.width = '0%';
  document.getElementById('capture-text').textContent = 'Launching Chrome...';
  document.getElementById('audio-status').textContent = 'Waiting...';
  document.getElementById('audio-status').className = 'stream-status';
  document.getElementById('video-status').textContent = 'Waiting...';
  document.getElementById('video-status').className = 'stream-status';
}

async function addCurrentToQueue() {
  if (!currentStreams || !selectedProfile) return null;

  const url = document.getElementById('drive-url').value.trim();

  return invoke('add_to_queue', {
    url,
    fileId: currentFileId,
    profileName: selectedProfile.name,
    profilePath: selectedProfile.path,
    audioUrl: currentStreams.audio,
    videoUrl: currentStreams.video,
    cookies: currentCookies,
  });
}

document.getElementById('add-queue-btn').addEventListener('click', async () => {
  try {
    await addCurrentToQueue();
    resetDownloadView();
    toast('Added to queue!', 'success');
    switchView('queue');
  } catch (err) {
    toast(`Failed to add: ${err}`, 'error');
  }
});

// ===== DOWNLOAD NOW =====
document.getElementById('download-now-btn').addEventListener('click', async () => {
  if (!currentStreams || !selectedProfile) return;

  const btn = document.getElementById('download-now-btn');
  btn.textContent = 'Starting...';
  btn.disabled = true;

  try {
    await addCurrentToQueue();
    resetDownloadView();
    toast('Download started!', 'success');
    switchView('queue');
  } catch (err) {
    toast(`Failed to start download: ${err}`, 'error');
  } finally {
    btn.textContent = 'Download Now';
    btn.disabled = false;
  }
});

// ===== QUEUE MANAGEMENT =====
let detailsModalItemId = null;

listen('queue-updated', (event) => {
  queue = event.payload;
  updateBadge();
  updateStats();
  updateQueueControls();
  if (views.queue.classList.contains('active')) {
    renderQueue();
  }
  refreshDetailsModal();
});

listen('history-updated', (event) => {
  history = event.payload;
  updateStats();
  if (views.history.classList.contains('active')) {
    renderHistory();
  }
});

listen('stats-updated', (event) => {
  appStats = event.payload;
  updateStats();
  updateQueueControls();
});

listen('download-progress', (event) => {
  const p = event.payload;
  const item = queue.find((entry) => entry.id === p.item_id);
  if (item) {
    item.progress = p.progress;
    if (p.audio_progress != null) item.audio_progress = p.audio_progress;
    if (p.video_progress != null) item.video_progress = p.video_progress;
    item.message = p.message;
    if (p.status) item.status = p.status;
    if (p.current_command) item.current_command = p.current_command;
    if (p.details_log) item.details_log = p.details_log;
    else if (p.log_line) {
      item.details_log = item.details_log
        ? `${item.details_log}\n${p.log_line}`
        : p.log_line;
    }
  }

  updateBadge();
  updateStats();

  const itemEl = document.querySelector(`[data-id="${p.item_id}"]`);
  if (itemEl) {
    const audio = Math.round(p.audio_progress ?? item?.audio_progress ?? 0);
    const video = Math.round(p.video_progress ?? item?.video_progress ?? 0);
    const total = Math.round(p.progress ?? 0);

    itemEl.querySelectorAll('[data-fill-key="audio"]').forEach((el) => {
      el.style.width = `${audio}%`;
    });
    itemEl.querySelectorAll('[data-progress-key="audio"]').forEach((el) => {
      el.textContent = `${audio}%`;
    });
    itemEl.querySelectorAll('[data-fill-key="video"]').forEach((el) => {
      el.style.width = `${video}%`;
    });
    itemEl.querySelectorAll('[data-progress-key="video"]').forEach((el) => {
      el.textContent = `${video}%`;
    });
    itemEl.querySelectorAll('[data-fill-key="total"]').forEach((el) => {
      el.style.width = `${total}%`;
    });
    itemEl.querySelectorAll('[data-progress-key="total"]').forEach((el) => {
      el.textContent = `${total}%`;
    });

    const statusLine = itemEl.querySelector('.progress-status-line');
    if (statusLine) statusLine.textContent = p.message;
    else {
      const label = itemEl.querySelector('.progress-label');
      if (label && !itemEl.querySelector('.download-card-progress-split')) {
        label.textContent = p.message;
      }
    }
  }

  refreshDetailsModal();
});

function updateBadge() {
  const active = queue.filter((q) => ['queued', 'downloading', 'merging', 'paused'].includes(q.status)).length;
  document.getElementById('queue-badge').textContent = active;
  document.getElementById('queue-badge').style.display = active > 0 ? 'block' : 'none';
}

function updateStats() {
  const downloaded = appStats.downloaded_total ?? history.filter((q) => q.status === 'completed').length;
  const queued = appStats.queue_active ?? queue.filter((q) => ['queued', 'downloading', 'merging', 'paused'].includes(q.status)).length;
  document.getElementById('stat-downloaded').textContent = downloaded;
  document.getElementById('stat-queued').textContent = queued;
}

function updateQueueControls() {
  const paused = appStats.queue_paused;
  document.getElementById('pause-queue-btn').classList.toggle('hidden', paused);
  document.getElementById('resume-queue-btn').classList.toggle('hidden', !paused);
}

const ACTION_ICONS = {
  info: '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><circle cx="12" cy="12" r="10"/><line x1="12" y1="16" x2="12" y2="12"/><line x1="12" y1="8" x2="12.01" y2="8"/></svg>',
  pause: '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="6" y="4" width="4" height="16"/><rect x="14" y="4" width="4" height="16"/></svg>',
  play: '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><polygon points="5 3 19 12 5 21 5 3"/></svg>',
  stop: '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><rect x="6" y="6" width="12" height="12"/></svg>',
  remove: '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><line x1="18" y1="6" x2="6" y2="18"/><line x1="6" y1="6" x2="18" y2="18"/></svg>',
  folder: '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><path d="M22 19a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l2 3h9a2 2 0 0 1 2 2z"/></svg>',
  trash: '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><polyline points="3 6 5 6 21 6"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6m3 0V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/></svg>',
  retry: '<svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"><polyline points="23 4 23 10 17 10"/><path d="M20.49 15a9 9 0 1 1-2.12-9.36L23 10"/></svg>',
};

function formatFileId(fileId) {
  if (!fileId) return 'Unknown file';
  if (fileId.length <= 28) return fileId;
  return `${fileId.slice(0, 12)}…${fileId.slice(-10)}`;
}

function formatRelativeDate(iso) {
  const date = new Date(iso);
  const now = new Date();
  const diffMs = now - date;
  const diffMins = Math.floor(diffMs / 60000);
  const diffHours = Math.floor(diffMs / 3600000);
  const diffDays = Math.floor(diffMs / 86400000);

  if (diffMins < 1) return 'Just now';
  if (diffMins < 60) return `${diffMins}m ago`;
  if (diffHours < 24) return `${diffHours}h ago`;
  if (diffDays < 7) return `${diffDays}d ago`;
  return date.toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' });
}

function statusConfig(status) {
  const map = {
    queued: { label: 'Queued', tone: 'neutral' },
    paused: { label: 'Paused', tone: 'warning' },
    analyzing: { label: 'Analyzing', tone: 'active' },
    detecting: { label: 'Analyzing', tone: 'active' },
    downloading: { label: 'Downloading', tone: 'active' },
    merging: { label: 'Merging', tone: 'active' },
    completed: { label: 'Completed', tone: 'success' },
    error: { label: 'Failed', tone: 'error' },
    cancelled: { label: 'Cancelled', tone: 'muted' },
  };
  return map[status] || { label: status, tone: 'neutral' };
}

function actionButton(onclick, title, icon, danger = false) {
  return `<button class="action-btn${danger ? ' danger' : ''}" onclick="${onclick}" title="${title}" type="button">${icon}</button>`;
}

function queueActionButtons(item) {
  const buttons = [actionButton(`viewQueueDetails('${item.id}')`, 'View details', ACTION_ICONS.info)];

  if (item.status === 'queued') {
    buttons.push(actionButton(`pauseQueueItem('${item.id}')`, 'Pause', ACTION_ICONS.pause));
    buttons.push(actionButton(`removeFromQueue('${item.id}')`, 'Remove', ACTION_ICONS.remove, true));
  } else if (item.status === 'paused') {
    buttons.push(actionButton(`resumeQueueItem('${item.id}')`, 'Resume', ACTION_ICONS.play));
    buttons.push(actionButton(`removeFromQueue('${item.id}')`, 'Remove', ACTION_ICONS.remove, true));
  } else if (item.status === 'downloading' || item.status === 'merging') {
    buttons.push(actionButton(`cancelQueueItem('${item.id}')`, 'Cancel', ACTION_ICONS.stop, true));
  } else if (item.status === 'completed' && item.output_path) {
    buttons.push(actionButton(`openFolder('${item.output_path}')`, 'Open folder', ACTION_ICONS.folder));
    buttons.push(actionButton(`removeFromQueue('${item.id}')`, 'Remove', ACTION_ICONS.remove, true));
  } else if (item.status === 'error' || item.status === 'cancelled') {
    buttons.push(actionButton(`removeFromQueue('${item.id}')`, 'Remove', ACTION_ICONS.remove, true));
  }

  return buttons.join('');
}

function historyActionButtons(item) {
  const buttons = [actionButton(`viewQueueDetails('${item.id}')`, 'View details', ACTION_ICONS.info)];
  if (item.status === 'error' || item.status === 'cancelled') {
    buttons.push(actionButton(`retryHistoryItem('${item.id}')`, 'Retry', ACTION_ICONS.retry));
  }
  if (item.output_path) {
    buttons.push(actionButton(`openFolder('${item.output_path}')`, 'Open folder', ACTION_ICONS.folder));
  }
  buttons.push(actionButton(`deleteHistoryItem('${item.id}')`, 'Delete', ACTION_ICONS.trash, true));
  return buttons.join('');
}

function renderEmptyState(title, hint) {
  return `
    <div class="empty-state">
      <div class="empty-icon">
        <svg width="40" height="40" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5">
          <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/>
          <polyline points="7 10 12 15 17 10"/>
          <line x1="12" y1="15" x2="12" y2="3"/>
        </svg>
      </div>
      <h3>${title}</h3>
      <p>${hint}</p>
    </div>
  `;
}

function renderMetaItem(label, text) {
  return `<span class="meta-item"><span class="meta-label">${label}</span><span>${text}</span></span>`;
}

function renderStreamProgressRow(label, percent, { compact = false, emphasis = false } = {}) {
  const value = Math.round(percent ?? 0);
  const toneClass = emphasis ? ' stream-progress-total' : compact ? ' stream-progress-compact' : '';
  return `
    <div class="stream-progress-row${toneClass}">
      <div class="progress-row">
        <span class="progress-label">${label}</span>
        <span class="progress-percent" data-progress-key="${label.toLowerCase()}">${value}%</span>
      </div>
      <div class="item-progress-bar${compact ? ' item-progress-bar-sm' : ''}">
        <div class="item-progress-fill" data-fill-key="${label.toLowerCase()}" style="width: ${value}%"></div>
      </div>
    </div>
  `;
}

function renderDownloadProgress(item) {
  const total = Math.round(item.progress ?? 0);
  const audio = Math.round(item.audio_progress ?? 0);
  const video = Math.round(item.video_progress ?? 0);
  const showStreams = item.status === 'downloading' || item.status === 'merging';

  if (showStreams) {
    return `
      <div class="download-card-progress download-card-progress-split">
        ${renderStreamProgressRow('Audio', audio, { compact: true })}
        ${renderStreamProgressRow('Video', video, { compact: true })}
        ${renderStreamProgressRow('Total', total, { emphasis: true })}
        <p class="progress-status-line">${item.message || 'Downloading...'}</p>
      </div>
    `;
  }

  return `
    <div class="download-card-progress">
      <div class="progress-row">
        <span class="progress-label">${item.message}</span>
        <span class="progress-percent" data-progress-key="total">${total}%</span>
      </div>
      <div class="item-progress-bar">
        <div class="item-progress-fill" data-fill-key="total" style="width: ${total}%"></div>
      </div>
    </div>
  `;
}

function renderQueueCard(item) {
  const status = statusConfig(item.status);
  const showProgress = ['queued', 'paused', 'downloading', 'merging', 'analyzing', 'detecting'].includes(item.status);

  return `
    <article class="download-card tone-${status.tone}" data-id="${item.id}">
      <div class="download-card-top">
        <span class="status-pill ${status.tone}">${status.label}</span>
        <h3 class="download-card-title" title="${item.file_id}">${formatFileId(item.file_id)}</h3>
        <div class="download-card-actions">${queueActionButtons(item)}</div>
      </div>
      <div class="download-card-meta">
        ${renderMetaItem('Profile', item.profile_name || 'Unknown profile')}
        ${renderMetaItem('Added', formatRelativeDate(item.created_at))}
        ${item.file_size ? renderMetaItem('Size', item.file_size) : ''}
      </div>
      ${showProgress ? renderDownloadProgress(item) : `
        <p class="download-card-message">${item.message || status.label}</p>
      `}
    </article>
  `;
}

function renderHistoryCard(item) {
  const status = statusConfig(item.status);

  return `
    <article class="download-card tone-${status.tone}">
      <div class="download-card-top">
        <span class="status-pill ${status.tone}">${status.label}</span>
        <h3 class="download-card-title" title="${item.file_id}">${formatFileId(item.file_id)}</h3>
        <div class="download-card-actions">${historyActionButtons(item)}</div>
      </div>
      <div class="download-card-meta">
        ${renderMetaItem('Profile', item.profile_name || 'Unknown profile')}
        ${renderMetaItem('Size', item.file_size || 'Unknown size')}
        ${renderMetaItem('Date', formatRelativeDate(item.completed_at || item.created_at))}
      </div>
      ${item.message && item.status !== 'completed' ? `<p class="download-card-message error-text">${item.message}</p>` : ''}
      ${item.output_path ? `<p class="download-card-path" title="${item.output_path}">${item.output_path}</p>` : ''}
    </article>
  `;
}

function renderListSection(title, count, cards) {
  return `
    <section class="list-section">
      <h2 class="list-section-title">${title}<span class="section-count">${count}</span></h2>
      <div class="list-section-cards">${cards}</div>
    </section>
  `;
}

function renderQueue() {
  const container = document.getElementById('queue-list');
  const active = queue.filter((item) => isActiveQueueStatus(item.status));

  if (active.length === 0) {
    container.innerHTML = renderEmptyState(
      'No downloads in queue',
      'Analyze media on the Download tab, then add or start a download.'
    );
    const subtitle = document.getElementById('queue-subtitle');
    if (subtitle) subtitle.textContent = 'No active downloads';
    return;
  }

  container.innerHTML = renderListSection('Active', active.length, active.map(renderQueueCard).join(''));

  const subtitle = document.getElementById('queue-subtitle');
  if (subtitle) {
    subtitle.textContent = `${active.length} active download${active.length === 1 ? '' : 's'}`;
  }
}

function isActiveQueueStatus(status) {
  return ['queued', 'paused', 'downloading', 'merging', 'analyzing', 'detecting'].includes(status);
}

function formatDate(iso) {
  return new Date(iso).toLocaleString();
}

async function removeFromQueue(id) {
  try {
    await invoke('remove_from_queue', { id });
    toast('Removed from queue', 'success');
  } catch (err) {
    toast(`Failed to remove: ${err}`, 'error');
  }
}

async function cancelQueueItem(id) {
  try {
    await invoke('cancel_queue_item', { id });
    toast('Cancelling download...', 'info');
  } catch (err) {
    toast(`Failed to cancel: ${err}`, 'error');
  }
}

async function pauseQueueItem(id) {
  try {
    await invoke('pause_queue_item', { id });
    toast('Item paused', 'success');
  } catch (err) {
    toast(`Failed to pause: ${err}`, 'error');
  }
}

async function resumeQueueItem(id) {
  try {
    await invoke('resume_queue_item', { id });
    toast('Item resumed', 'success');
  } catch (err) {
    toast(`Failed to resume: ${err}`, 'error');
  }
}

async function deleteHistoryItem(id) {
  try {
    await invoke('delete_history_item', { id });
    toast('Removed from history', 'success');
  } catch (err) {
    toast(`Failed to delete: ${err}`, 'error');
  }
}

async function retryHistoryItem(id) {
  try {
    await invoke('retry_history_item', { id });
    toast('Download re-queued', 'success');
    switchView('queue');
  } catch (err) {
    toast(`Failed to retry: ${err}`, 'error');
  }
}

async function openFolder(path) {
  try {
    await invoke('open_downloads_folder');
  } catch (err) {
    // Fallback: try to open parent directory
  }
}

function buildDetailsText(item) {
  const sections = [
    `Status: ${item.status}`,
    `Total progress: ${Math.round(item.progress)}%`,
    item.audio_progress != null ? `Audio progress: ${Math.round(item.audio_progress)}%` : null,
    item.video_progress != null ? `Video progress: ${Math.round(item.video_progress)}%` : null,
    `Message: ${item.message}`,
    `Profile: ${item.profile_name || 'Unknown'}`,
    `Created: ${formatDate(item.created_at)}`,
    item.completed_at ? `Completed: ${formatDate(item.completed_at)}` : null,
    item.output_path ? `Output: ${item.output_path}` : null,
    item.current_command ? `\nCurrent command:\n${item.current_command}` : null,
    `\nActivity log:\n${item.details_log || '(no output yet)'}`,
  ].filter(Boolean);

  return sections.join('\n');
}

function refreshDetailsModal() {
  if (!detailsModalItemId) return;
  const item = queue.find((entry) => entry.id === detailsModalItemId)
    || history.find((entry) => entry.id === detailsModalItemId);
  if (!item) return;

  document.getElementById('details-meta').innerHTML = `
    <div><strong>${item.file_id}</strong></div>
    <div>${item.status} • total ${Math.round(item.progress)}% • audio ${Math.round(item.audio_progress ?? 0)}% • video ${Math.round(item.video_progress ?? 0)}%</div>
    <div>${item.message}</div>
  `;
  document.getElementById('details-content').textContent = buildDetailsText(item);
}

function viewQueueDetails(id) {
  const item = queue.find((entry) => entry.id === id)
    || history.find((entry) => entry.id === id);
  if (!item) return;

  detailsModalItemId = id;
  document.getElementById('details-meta').innerHTML = `
    <div><strong>${item.file_id}</strong></div>
    <div>${item.status} • total ${Math.round(item.progress)}% • audio ${Math.round(item.audio_progress ?? 0)}% • video ${Math.round(item.video_progress ?? 0)}%</div>
    <div>${item.message}</div>
  `;
  document.getElementById('details-content').textContent = buildDetailsText(item);
  document.getElementById('details-modal').classList.remove('hidden');
}

function closeDetailsModal() {
  detailsModalItemId = null;
  document.getElementById('details-modal').classList.add('hidden');
}

window.viewQueueDetails = viewQueueDetails;
window.removeFromQueue = removeFromQueue;
window.cancelQueueItem = cancelQueueItem;
window.pauseQueueItem = pauseQueueItem;
window.resumeQueueItem = resumeQueueItem;
window.deleteHistoryItem = deleteHistoryItem;
window.retryHistoryItem = retryHistoryItem;
window.openFolder = openFolder;

document.getElementById('details-close').addEventListener('click', closeDetailsModal);
document.getElementById('details-backdrop').addEventListener('click', closeDetailsModal);

document.getElementById('clear-completed-btn').addEventListener('click', async () => {
  try {
    await invoke('clear_completed');
    toast('Queue cleared', 'success');
  } catch (err) {
    toast('Failed to clear', 'error');
  }
});

document.getElementById('pause-queue-btn').addEventListener('click', async () => {
  try {
    await invoke('pause_queue');
    toast('Queue paused', 'info');
  } catch (err) {
    toast(`Failed to pause queue: ${err}`, 'error');
  }
});

document.getElementById('resume-queue-btn').addEventListener('click', async () => {
  try {
    await invoke('resume_queue');
    toast('Queue resumed', 'success');
  } catch (err) {
    toast(`Failed to resume queue: ${err}`, 'error');
  }
});

// ===== HISTORY =====
function renderHistory() {
  const container = document.getElementById('history-list');
  const subtitle = document.getElementById('history-subtitle');

  if (history.length === 0) {
    container.innerHTML = renderEmptyState(
      'No downloads yet',
      'Completed and failed downloads will appear here.'
    );
    if (subtitle) subtitle.textContent = 'Past downloads and their status';
    return;
  }

  const completed = history.filter((item) => item.status === 'completed').length;
  if (subtitle) {
    subtitle.textContent = `${history.length} total · ${completed} completed`;
  }

  container.innerHTML = history.map(renderHistoryCard).join('');
}

// ===== SETTINGS =====
function formatProfileLabel(profile) {
  const email = profile.emails?.[0] || 'No email';
  return `${profile.name} (${email})`;
}

function populateDefaultProfileSelect(profiles) {
  const select = document.getElementById('setting-default-profile');
  const currentValue = settings.default_profile || '';

  select.innerHTML = '<option value="">Ask every time</option>';
  profiles.forEach((profile) => {
    const option = document.createElement('option');
    option.value = profile.name;
    option.textContent = formatProfileLabel(profile);
    select.appendChild(option);
  });

  select.value = profiles.some((profile) => profile.name === currentValue)
    ? currentValue
    : '';
}

async function loadChromeProfiles() {
  try {
    return await invoke('detect_profiles');
  } catch (err) {
    console.error('Failed to load Chrome profiles:', err);
    return [];
  }
}

function collectSettingsFromForm() {
  return {
    download_dir: document.getElementById('setting-download-dir').value,
    max_concurrent: Number(document.getElementById('setting-concurrent').value),
    rate_limit: document.getElementById('setting-rate-limit').value,
    auto_start: document.getElementById('setting-auto-start').checked,
    default_profile: document.getElementById('setting-default-profile').value || null,
    transfer_workers: Number(document.getElementById('setting-transfer-workers').value),
  };
}

async function saveSettings(showToast = true) {
  try {
    settings = await invoke('save_app_settings', {
      settings: collectSettingsFromForm(),
    });
    if (showToast) {
      toast('Settings saved', 'success');
    }
  } catch (err) {
    toast(`Failed to save settings: ${err}`, 'error');
  }
}

async function loadSettings() {
  try {
    settings = await invoke('app_settings');
    const profiles = await loadChromeProfiles();
    populateDefaultProfileSelect(profiles);

    document.getElementById('setting-download-dir').value = settings.download_dir;
    document.getElementById('setting-concurrent').value = settings.max_concurrent;
    document.getElementById('concurrent-value').textContent = settings.max_concurrent;
    document.getElementById('setting-transfer-workers').value = settings.transfer_workers ?? settings.download_connections ?? 4;
    document.getElementById('transfer-workers-value').textContent = settings.transfer_workers ?? settings.download_connections ?? 4;
    document.getElementById('setting-rate-limit').value = settings.rate_limit;
    document.getElementById('setting-auto-start').checked = settings.auto_start;
    document.getElementById('setting-default-profile').value = settings.default_profile || '';
    await refreshDependencyPanel();
  } catch (err) {
    console.error('Failed to load settings:', err);
  }
}

document.getElementById('setting-concurrent').addEventListener('input', (e) => {
  document.getElementById('concurrent-value').textContent = e.target.value;
});

document.getElementById('setting-transfer-workers').addEventListener('input', (e) => {
  document.getElementById('transfer-workers-value').textContent = e.target.value;
});

['setting-concurrent', 'setting-transfer-workers', 'setting-rate-limit', 'setting-auto-start', 'setting-default-profile'].forEach((id) => {
  const element = document.getElementById(id);
  element.addEventListener('change', () => saveSettings());
});

document.getElementById('browse-dir-btn').addEventListener('click', async () => {
  // Would use Tauri dialog API
  toast('Directory selection not yet implemented', 'warning');
});

// ===== AUTO-PASTE FROM CLIPBOARD =====
window.addEventListener('focus', async () => {
  try {
    const text = (await readClipboardText())?.trim();
    const input = document.getElementById('drive-url');
    
    if (text && text.includes('drive.google.com') && !input.value && document.activeElement !== input) {
      input.value = text;
      toast('Drive link detected in clipboard!', 'success');
    }
  } catch (e) {
    // Ignore clipboard errors on focus
  }
});

// ===== DEPENDENCY SETUP =====
const setupOverlay = document.getElementById('setup-overlay');
const setupMessage = document.getElementById('setup-message');
const setupFill = document.getElementById('setup-fill');
const setupStatusList = document.getElementById('setup-status-list');
const setupActions = document.getElementById('setup-actions');
const setupRetryBtn = document.getElementById('setup-retry-btn');
const setupContinueBtn = document.getElementById('setup-continue-btn');

const DEPENDENCY_LABELS = {
  python: 'Python + Playwright',
  ffmpeg: 'FFmpeg',
  aria2: 'aria2',
  chrome: 'Google Chrome',
};

async function refreshDependencyPanel() {
  try {
    const statuses = await invoke('get_dependency_status');
    renderDependencyStatus(statuses);
    const settingsList = document.getElementById('settings-deps-list');
    if (settingsList) {
      settingsList.innerHTML = statuses.map((item) => {
        const label = DEPENDENCY_LABELS[item.name] || item.name;
        const tone = item.ready ? 'ready' : 'missing';
        const value = item.ready ? 'Ready' : item.message;
        return `
          <li>
            <span class="status-label">${label}</span>
            <span class="status-value ${tone}">${value}</span>
          </li>
        `;
      }).join('');
    }
  } catch (err) {
    console.error('Failed to load dependency status:', err);
  }
}

document.getElementById('setup-deps-btn').addEventListener('click', async () => {
  await runDependencySetup();
  await refreshDependencyPanel();
});

function renderDependencyStatus(statuses) {
  setupStatusList.innerHTML = statuses.map((item) => {
    const label = DEPENDENCY_LABELS[item.name] || item.name;
    const tone = item.ready ? 'ready' : 'missing';
    const value = item.ready ? 'Ready' : item.message;
    return `
      <li>
        <span class="status-label">${label}</span>
        <span class="status-value ${tone}">${value}</span>
      </li>
    `;
  }).join('');
}

function showSetupOverlay(show) {
  setupOverlay.classList.toggle('hidden', !show);
}

function updateSetupProgress(progress, message) {
  setupFill.style.width = `${Math.max(0, Math.min(progress, 1)) * 100}%`;
  if (message) setupMessage.textContent = message;
}

async function runDependencySetup() {
  setupActions.classList.add('hidden');
  setupContinueBtn.classList.add('hidden');
  setupRetryBtn.classList.remove('hidden');
  showSetupOverlay(true);
  updateSetupProgress(0, 'Downloading and configuring dependencies...');

  try {
    const statuses = await invoke('ensure_dependencies');
    renderDependencyStatus(statuses);
    updateSetupProgress(1, 'Setup complete');

    const chromeMissing = statuses.some((item) => item.name === 'chrome' && !item.ready);
    const otherMissing = statuses.some((item) => item.name !== 'chrome' && !item.ready);

    if (otherMissing) {
      setupMessage.textContent = 'Some dependencies failed to install. Check your internet connection and retry.';
      setupActions.classList.remove('hidden');
      return false;
    }

    if (chromeMissing) {
      setupMessage.textContent = 'Install Google Chrome and sign in, then continue.';
      setupActions.classList.remove('hidden');
      setupContinueBtn.classList.remove('hidden');
      return false;
    }

    showSetupOverlay(false);
    return true;
  } catch (err) {
    setupMessage.textContent = `Setup failed: ${err}`;
    setupActions.classList.remove('hidden');
    return false;
  }
}

setupRetryBtn.addEventListener('click', () => {
  runDependencySetup();
});

setupContinueBtn.addEventListener('click', () => {
  showSetupOverlay(false);
});

listen('setup-progress', (event) => {
  const { progress, message } = event.payload;
  updateSetupProgress(progress, message);
});

// ===== INIT =====
(async () => {
  try {
    const existing = await invoke('get_dependency_status');
    const needsSetup = existing.some((item) => !item.ready && item.name !== 'chrome');
    if (needsSetup) {
      await runDependencySetup();
    } else {
      renderDependencyStatus(existing);
      if (existing.some((item) => item.name === 'chrome' && !item.ready)) {
        showSetupOverlay(true);
        setupMessage.textContent = 'Install Google Chrome and sign in to your Google account.';
        setupActions.classList.remove('hidden');
        setupContinueBtn.classList.remove('hidden');
      }
    }
  } catch (err) {
    console.error('Dependency check failed:', err);
    await runDependencySetup();
  }

  try {
    queue = await invoke('get_queue');
    history = await invoke('get_history');
    appStats = await invoke('get_app_stats');
    renderQueue();
    renderHistory();
  } catch (err) {
    console.error('Failed to load queue/history:', err);
  }
  await loadSettings();
  updateBadge();
  updateStats();
  updateQueueControls();
})();