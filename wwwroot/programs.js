(() => {
  const priority = $("#priority"), list = $("#exeName");
  const presets = $("#cpuPresets"), map = $("#coreMap");
  let path, cpus = [], selected = new Set(), busy = false;
  let catalog = [], paths = [];
  const ids = () => cpus.map(c => c.id);

  function refresh() {
    const empty = cpus.length && !selected.size;
    $("#threadCount").textContent = cpus.length ? "Потоки · " + selected.size + " из " + cpus.length : "";
    $("#cpuHint").textContent = !cpus.length ? "Доступны все потоки. Ручной выбор для нескольких групп процессоров не поддерживается."
      : empty ? "Выберите хотя бы один поток."
      : "Нажмите на номер потока, чтобы включить или отключить его.";
    for (const button of map.querySelectorAll("button"))
      button.ariaPressed = String(selected.has(+button.dataset.id));
    for (const button of presets.children)
      button.ariaPressed = String(button.threads.length === selected.size && button.threads.every(id => selected.has(id)));
    $("#runUser").disabled = busy || !path || !!empty;
    priority.disabled = busy || !path;
    for (const button of document.querySelectorAll("#coreMap button, #cpuPresets button")) button.disabled = busy || !path;
    list.disabled = busy || (!paths.length && !catalog.length);
    $("#removeProgram").disabled = !path || busy;
    $("#runUser").textContent = busy ? "Запускаем…" : "Запустить";
    $("#pickProgram").disabled = busy;
  }

  function save() {
    refresh();
    if (!path || (cpus.length && !selected.size)) return;
    post({ type: "saveProgram", priority: priority.value, threads: [...selected] });
  }

  function drawCores(hasHybridCores) {
    presets.replaceChildren();
    map.replaceChildren();
    if (!cpus.length) return;
    const cores = Map.groupBy(cpus, c => c.core);
    const classes = new Set(cpus.map(c => c.efficiency));
    const hybrid = hasHybridCores && classes.size > 1;
    const fastest = Math.max(...classes);
    const p = [], e = [], noHt = [];
    const performanceRow = document.createElement("div"), efficiencyRow = document.createElement("div");
    map.append(performanceRow);
    if (hybrid) map.append(efficiencyRow);
    let pIndex = 0, eIndex = 0;
    for (const [core, threads] of cores) {
      const efficient = hybrid && threads[0].efficiency !== fastest;
      if (!efficient) noHt.push(threads[0].id);
      const box = document.createElement("div");
      box.className = "cpuCore" + (efficient ? " efficient" : "");
      const label = document.createElement("b");
      label.textContent = hybrid ? (efficient ? "E" + eIndex++ : "P" + pIndex++) : "Ядро " + core;
      box.append(label);
      for (const {id} of threads) {
        (efficient ? e : p).push(id);
        const button = document.createElement("button");
        button.dataset.id = id;
        button.textContent = id;
        button.title = label.textContent + " · поток " + id;
        button.setAttribute("aria-label", button.title);
        button.onclick = () => {
          if (selected.has(id)) selected.delete(id); else selected.add(id);
          save();
        };
        box.append(button);
      }
      (efficient ? efficiencyRow : performanceRow).append(box);
    }
    function preset(text, threads) {
      const button = document.createElement("button");
      button.threads = threads;
      button.textContent = text;
      button.onclick = () => { selected = new Set(threads); save(); };
      presets.append(button);
    }
    preset(hybrid ? "Все потоки" : "Все ядра и потоки", ids());
    if (hybrid) preset("Только P", p);
    if (p.length > noHt.length) preset(hybrid ? "Только P без HT" : "По одному потоку на ядро", noHt);
    if (hybrid) preset("Только E", e);
  }

  const menu = $("#appMenu"), search = $("#appSearch"), options = $("#appOptions");
  const icons = new Map();
  let rows = [], active = -1;
  const fileName = p => p.split("\\").pop();
  const displayName = p => catalog.find(x => x.game && x.path.toLowerCase() === p.toLowerCase())?.name || fileName(p);

  function appLabel(node, file, name) {
    const icon = document.createElement("span");
    icon.className = "appIcon";
    icon.dataset.file = file.toLowerCase();
    const text = document.createElement("span");
    text.textContent = name;
    node.replaceChildren(icon, text);
    node.title = file;
  }

  function paintIcons() {
    for (const icon of document.querySelectorAll(".appIcon:empty")) {
      const src = icons.get(icon.dataset.file);
      if (!src) continue;
      const img = new Image();
      img.alt = "";
      img.src = src;
      icon.append(img);
    }
  }

  function highlight(index) {
    rows[active]?.classList.remove("highlight");
    active = index;
    if (!rows[index]) { search.removeAttribute("aria-activedescendant"); return; }
    const row = rows[index];
    row.classList.add("highlight");
    search.setAttribute("aria-activedescendant", row.id);
    row.scrollIntoView({block: "nearest"});
  }

  function closeMenu(focus = false) {
    menu.hidden = true;
    list.setAttribute("aria-expanded", "false");
    if (focus) list.focus();
  }

  function choose(file) {
    closeMenu(true);
    const index = paths.indexOf(file);
    post(index >= 0 ? {type: "selectProgram", index} : {type: "addFromCatalog", path: file});
  }

  function filterApps() {
    const terms = search.value.trim().toLowerCase().split(/\s+/);
    options.replaceChildren();
    rows = [];
    active = -1;
    function group(title, items) {
      const matches = items.filter(item => {
        const label = (item.name + " " + item.path).toLowerCase();
        return terms.every(term => label.includes(term));
      });
      if (!matches.length) return;
      const heading = document.createElement("div");
      heading.className = "appGroup";
      heading.textContent = title;
      options.append(heading);
      for (const item of matches) {
        const row = document.createElement("div");
        row.id = "appOption" + rows.length;
        row.setAttribute("role", "option");
        row.setAttribute("aria-selected", String(path === item.path));
        appLabel(row, item.path, item.name);
        row.onclick = () => choose(item.path);
        options.append(row);
        rows.push(row);
      }
    }
    const saved = new Set(paths.map(p => p.toLowerCase()));
    const available = catalog.filter(x => !saved.has(x.path.toLowerCase()));
    group("Мои профили", paths.map(p => ({path: p, name: displayName(p)})));
    group("Игры", available.filter(x => x.game));
    group("Открытые приложения", available.filter(x => !x.game && x.running));
    group("Установленные приложения", available.filter(x => !x.game && !x.running));
    if (!rows.length) {
      const empty = document.createElement("div");
      empty.className = "appEmpty";
      empty.textContent = "Ничего не найдено";
      options.append(empty);
    }
    paintIcons();
    options.scrollTop = 0;
    highlight(rows.length ? 0 : -1);
  }

  function fillList() {
    if (path) appLabel(list, path, displayName(path));
    else { list.textContent = "Выберите программу"; list.title = ""; }
    paintIcons();
    if (!menu.hidden) filterApps();
  }

  function openMenu() {
    menu.hidden = false;
    list.setAttribute("aria-expanded", "true");
    search.value = "";
    filterApps();
    search.focus();
  }
  list.onclick = () => menu.hidden ? openMenu() : closeMenu();
  list.onkeydown = e => {
    if (e.key === "ArrowDown") { e.preventDefault(); openMenu(); }
  };
  search.oninput = filterApps;
  search.onkeydown = e => {
    if (e.isComposing) return;
    if (e.key === "Escape") { e.preventDefault(); closeMenu(true); }
    if (e.key === "Enter") { e.preventDefault(); rows[active]?.click(); }
    if (rows.length && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
      e.preventDefault();
      highlight((active + (e.key === "ArrowDown" ? 1 : -1) + rows.length) % rows.length);
    }
  };
  for (const event of ["pointerdown", "focusin"]) document.addEventListener(event, e => {
    if (!menu.hidden && !e.target.closest(".appPicker")) closeMenu();
  });

  function loadProfile(message) {
    const profile = message.profile;
    path = profile?.path;
    busy = message.launching;
    cpus = message.cpus;
    paths = message.paths;
    fillList();
    $("#exePath").title = $("#exePath").textContent = path || "Исполняемый файл Windows (.exe)";
    priority.value = profile?.priority || "default";
    selected = new Set(profile?.threads ?? ids());
    drawCores(message.hybrid === true);
    refresh();
  }

  $('nav [data-page="programs"]').addEventListener("click", () => {
    post({type:"programInfo"});
    post({type:"discoverPrograms"});
  });
  $("#pickProgram").onclick = () => post({ type: "pickProgram" });
  $("#removeProgram").onclick = () => {
    if (confirm("Удалить профиль из Pulse? Сам файл останется на диске.")) {
      post({ type: "removeProgram" });
    }
  };
  priority.onchange = save;
  $("#runUser").onclick = () => {
    busy = true;
    refresh();
    post({ type: "launchProgram" });
  };
  window.chrome?.webview?.addEventListener("message", ({ data }) => {
    if (data.type === "programInfo") loadProfile(data);
    if (data.type === "programIcons") {
      for (const item of data.icons) if (item.src) icons.set(item.path.toLowerCase(), item.src);
      paintIcons();
    }
    if (data.type === "programCatalog") { catalog = data.catalog; fillList(); refresh(); }
    if (data.type === "launchDone") { busy = false; refresh(); }
  });
})();
