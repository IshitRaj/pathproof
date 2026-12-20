"use strict";

(function () {
  const MAX_GRAPH_NODES = 35;
  const NODE_RADIUS = 19;
  const ACCEPT_INNER_RADIUS = 14.5;
  const COL_GAP = 148;
  const ROW_GAP = 92;

  const PRESET_SHORT_LABELS = {
    "docker-leak": "Docker .env Leak",
    "dead-negation": "Git dist/ Pruning",
    "glob-refactor": "Glob * vs **",
    "equivalent-syntax": "Equivalent Syntax",
  };

  const EQUIVALENT_PRESET = {
    id: "equivalent-syntax",
    name: "Equivalent Syntax",
    description:
      "Unanchored .env and *.log in .gitignore are mathematically identical to **/.env and **/*.log across all relative paths.",
    left_dialect: "gitignore",
    right_dialect: "gitignore",
    left: "# Implicit unanchored Git rules\n.env\n*.log\n",
    right: "# Explicit globstar form\n**/.env\n**/*.log\n",
    sample_path: "a/.env",
  };

  const ISSUE_KIND_LABELS = {
    dead_negation_pruned: "Dead negation (pruned parent)",
    dead_negation_no_effect: "Dead negation (no effect)",
    redundant_rule: "Redundant rule",
    overridden_rule: "Overridden rule",
    syntax_warning: "Syntax warning",
  };

  const state = {
    presets: [],
    activePresetId: null,
    activeInspectorTab: "explain",
    diffResponse: null,
    lintLeft: null,
    lintRight: null,
    explainResponse: null,
    selectedWitness: null,
    activeGraphView: "only_left",
    graphDisplayMode: "witness_focus",
    rulesetGraphs: {
      left_dfa: null,
      right_dfa: null,
    },
    svgViewBox: null,
    svgFitBox: null,
    panning: null,
    autoRunTimer: null,
    seq: {
      diff: 0,
      lintLeft: 0,
      lintRight: 0,
      explain: 0,
      graph: 0,
    },
  };

  const dom = {
    settingsToggle: document.getElementById("settings-toggle"),
    settingsPopover: document.getElementById("settings-popover"),
    strictToggle: document.getElementById("strict-toggle"),
    limitInput: document.getElementById("limit-input"),
    maxStatesInput: document.getElementById("max-states-input"),
    runAllBtn: document.getElementById("run-all-btn"),
    themeToggle: document.getElementById("theme-toggle"),

    presetButtons: document.getElementById("preset-buttons"),
    exampleHintBar: document.getElementById("example-hint-bar"),
    presetDescription: document.getElementById("preset-description"),

    errorBanner: document.getElementById("error-banner"),
    errorCode: document.getElementById("error-code"),
    errorMessage: document.getElementById("error-message"),
    errorDismiss: document.getElementById("error-dismiss"),

    leftDropZone: document.getElementById("left-drop-zone"),
    rightDropZone: document.getElementById("right-drop-zone"),
    leftLabel: document.getElementById("left-label"),
    rightLabel: document.getElementById("right-label"),
    leftDialect: document.getElementById("left-dialect"),
    rightDialect: document.getElementById("right-dialect"),
    leftEditor: document.getElementById("left-editor"),
    rightEditor: document.getElementById("right-editor"),
    leftGutter: document.getElementById("left-gutter"),
    rightGutter: document.getElementById("right-gutter"),
    leftFileInput: document.getElementById("left-file-input"),
    rightFileInput: document.getElementById("right-file-input"),
    leftLoadBtn: document.getElementById("left-load-btn"),
    rightLoadBtn: document.getElementById("right-load-btn"),
    leftClearBtn: document.getElementById("left-clear-btn"),
    rightClearBtn: document.getElementById("right-clear-btn"),
    leftLintPill: document.getElementById("left-lint-pill"),
    rightLintPill: document.getElementById("right-lint-pill"),
    swapBtn: document.getElementById("swap-btn"),

    verdictBadge: document.getElementById("verdict-badge"),
    verdictSummary: document.getElementById("verdict-summary"),
    diffStats: document.getElementById("diff-stats"),
    witnessContainer: document.getElementById("witness-container"),
    onlyLeftRow: document.getElementById("only-left-row"),
    onlyRightRow: document.getElementById("only-right-row"),
    onlyLeftList: document.getElementById("only-left-list"),
    onlyRightList: document.getElementById("only-right-list"),

    inspectorTabs: document.querySelectorAll("[data-inspector-tab]"),
    automatonTabCount: document.getElementById("automaton-tab-count"),
    linterTabCount: document.getElementById("linter-tab-count"),
    explainSection: document.getElementById("explain-section"),
    graphSection: document.getElementById("graph-section"),
    lintSection: document.getElementById("lint-section"),

    explainForm: document.getElementById("explain-form"),
    explainPathInput: document.getElementById("explain-path-input"),
    explainActiveBar: document.getElementById("explain-active-bar"),
    explainActivePath: document.getElementById("explain-active-path"),
    explainAgreementBadge: document.getElementById("explain-agreement-badge"),
    explainLeftDialect: document.getElementById("explain-left-dialect"),
    explainRightDialect: document.getElementById("explain-right-dialect"),
    explainLeftVerdict: document.getElementById("explain-left-verdict"),
    explainRightVerdict: document.getElementById("explain-right-verdict"),
    explainLeftBody: document.getElementById("explain-left-body"),
    explainRightBody: document.getElementById("explain-right-body"),

    graphTabs: document.getElementById("graph-tabs"),
    graphModeTabs: document.getElementById("graph-mode-tabs"),
    tabCountOnlyLeft: document.getElementById("tab-count-only_left"),
    tabCountOnlyRight: document.getElementById("tab-count-only_right"),
    graphInfoBanner: document.getElementById("graph-info-banner"),
    graphStage: document.getElementById("graph-stage"),
    graphEmpty: document.getElementById("graph-empty"),
    dfaSvg: document.getElementById("dfa-svg"),
    graphMeta: document.getElementById("graph-meta"),
    graphInspect: document.getElementById("graph-inspect"),
    zoomOutBtn: document.getElementById("zoom-out-btn"),
    zoomFitBtn: document.getElementById("zoom-fit-btn"),
    zoomInBtn: document.getElementById("zoom-in-btn"),
    graphExpandBtn: document.getElementById("graph-expand-btn"),

    lintLeftDialect: document.getElementById("lint-left-dialect"),
    lintRightDialect: document.getElementById("lint-right-dialect"),
    lintLeftSummary: document.getElementById("lint-left-summary"),
    lintRightSummary: document.getElementById("lint-right-summary"),
    lintLeftList: document.getElementById("lint-left-list"),
    lintRightList: document.getElementById("lint-right-list"),
  };

  // HTML5 parses <svg> directly into the SVG XML namespace without needing a literal URL.
  const SVG_NS = dom.dfaSvg.namespaceURI;

  function el(tag, className, text) {
    const node = document.createElement(tag);
    if (className) {
      node.className = className;
    }
    if (text !== undefined && text !== null) {
      node.textContent = String(text);
    }
    return node;
  }

  function svgEl(tag, attrs, text) {
    const node = document.createElementNS(SVG_NS, tag);
    if (attrs) {
      for (const [key, val] of Object.entries(attrs)) {
        if (val !== undefined && val !== null) {
          node.setAttribute(key, String(val));
        }
      }
    }
    if (text !== undefined && text !== null) {
      node.textContent = String(text);
    }
    return node;
  }

  function showError(code, message) {
    dom.errorCode.textContent = code || "error";
    dom.errorMessage.textContent = message || "An unexpected error occurred.";
    dom.errorBanner.hidden = false;
  }

  function clearError() {
    dom.errorBanner.hidden = true;
    dom.errorCode.textContent = "";
    dom.errorMessage.textContent = "";
  }

  function readNumericSetting(inputEl, fallback, min, max) {
    const parsed = Number.parseInt(inputEl.value, 10);
    if (!Number.isFinite(parsed)) {
      return fallback;
    }
    return Math.max(min, Math.min(max, parsed));
  }

  async function apiRequest(url, method, payload) {
    const init = {
      method,
      headers: { Accept: "application/json" },
    };
    if (payload !== undefined) {
      init.headers["Content-Type"] = "application/json";
      init.body = JSON.stringify(payload);
    }

    let response;
    try {
      response = await fetch(url, init);
    } catch (err) {
      const detail = err instanceof Error ? err.message : String(err);
      throw { code: "network_error", error: "Local server unreachable: " + detail };
    }

    let body = null;
    try {
      body = await response.json();
    } catch (_err) {
      body = null;
    }

    if (!response.ok) {
      const code =
        body && typeof body.code === "string"
          ? body.code
          : "http_" + String(response.status);
      const message =
        body && typeof body.error === "string"
          ? body.error
          : "Request failed with HTTP " + String(response.status);
      throw { code, error: message };
    }

    return body;
  }

  function setInspectorTab(tabName) {
    state.activeInspectorTab = tabName;

    dom.inspectorTabs.forEach((btn) => {
      const active = btn.dataset.inspectorTab === tabName;
      btn.classList.toggle("is-active", active);
      btn.setAttribute("aria-selected", active ? "true" : "false");
    });

    dom.explainSection.hidden = tabName !== "explain";
    dom.graphSection.hidden = tabName !== "automaton";
    dom.lintSection.hidden = tabName !== "linter";

    if (tabName === "automaton") {
      if (
        (state.activeGraphView === "left_dfa" || state.activeGraphView === "right_dfa") &&
        !state.rulesetGraphs[state.activeGraphView]
      ) {
        fetchRulesetGraph(state.activeGraphView);
      } else {
        renderActiveGraph();
      }
    }
  }

  function setSettingsOpen(open) {
    dom.settingsPopover.hidden = !open;
    dom.settingsToggle.setAttribute("aria-expanded", open ? "true" : "false");
  }

  function updateGutter(side) {
    const textarea = side === "left" ? dom.leftEditor : dom.rightEditor;
    const gutter = side === "left" ? dom.leftGutter : dom.rightGutter;
    const lintReport = side === "left" ? state.lintLeft : state.lintRight;

    const lineCount = Math.max(1, textarea.value.split("\n").length);
    const severityByLine = new Map();

    if (lintReport && Array.isArray(lintReport.issues)) {
      for (const issue of lintReport.issues) {
        const existing = severityByLine.get(issue.line);
        if (issue.severity === "error" || !existing) {
          severityByLine.set(issue.line, issue.severity);
        }
      }
    }

    const fragment = document.createDocumentFragment();
    for (let lineNo = 1; lineNo <= lineCount; lineNo += 1) {
      const sev = severityByLine.get(lineNo);
      const cls =
        sev === "error"
          ? "gutter-line line-err"
          : sev === "warning"
            ? "gutter-line line-warn"
            : "gutter-line";
      fragment.appendChild(el("div", cls, String(lineNo)));
    }

    gutter.replaceChildren(fragment);
    gutter.scrollTop = textarea.scrollTop;
  }

  function renderPresetButtons() {
    const fragment = document.createDocumentFragment();

    const customOpt = el("option", null, "Custom");
    customOpt.value = "";
    fragment.appendChild(customOpt);

    for (const preset of state.presets) {
      const label = PRESET_SHORT_LABELS[preset.id] || preset.name;
      const opt = el("option", null, label);
      opt.value = preset.id;
      fragment.appendChild(opt);
    }

    dom.presetButtons.replaceChildren(fragment);
    syncPresetSelection();
  }

  function syncPresetSelection() {
    const active = state.presets.find((p) => p.id === state.activePresetId) || null;
    dom.presetButtons.value = active ? active.id : "";
    if (active) {
      dom.presetDescription.textContent = active.description;
      dom.exampleHintBar.hidden = false;
    } else {
      dom.presetDescription.textContent = "";
      dom.exampleHintBar.hidden = true;
    }
  }

  function detectDialectFromFilename(filename) {
    const base = String(filename || "").split("/").pop().split("\\").pop().toLowerCase();
    if (base === ".dockerignore" || base.endsWith(".dockerignore")) {
      return "dockerignore";
    }
    if (
      base === ".gitignore" ||
      base === ".npmignore" ||
      base === ".eslintignore" ||
      base === ".prettierignore" ||
      base.endsWith(".gitignore")
    ) {
      return "gitignore";
    }
    return "glob";
  }

  async function loadLocalFile(side, file) {
    if (!file) {
      return;
    }

    try {
      const content = await file.text();
      const dialect = detectDialectFromFilename(file.name);

      if (side === "left") {
        dom.leftEditor.value = content;
        dom.leftDialect.value = dialect;
        dom.leftLabel.textContent = file.name;
      } else {
        dom.rightEditor.value = content;
        dom.rightDialect.value = dialect;
        dom.rightLabel.textContent = file.name;
      }

      state.activePresetId = null;
      syncPresetSelection();
      updateGutter(side);
      await runAllAnalysis(null);
    } catch (err) {
      const detail = err instanceof Error ? err.message : String(err);
      showError("file_read_error", "Could not read local file: " + detail);
    }
  }

  function cancelAutoAnalysis() {
    if (state.autoRunTimer !== null) {
      window.clearTimeout(state.autoRunTimer);
      state.autoRunTimer = null;
    }
  }

  function scheduleAutoAnalysis() {
    cancelAutoAnalysis();
    state.autoRunTimer = window.setTimeout(() => {
      state.autoRunTimer = null;
      runAllAnalysis(null);
    }, 320);
  }

  function clearEditor(side) {
    if (side === "left") {
      dom.leftEditor.value = "";
      dom.leftLabel.textContent = "Left";
    } else {
      dom.rightEditor.value = "";
      dom.rightLabel.textContent = "Right";
    }

    state.activePresetId = null;
    syncPresetSelection();
    updateGutter(side);
    runAllAnalysis(null);
  }

  function defaultLabelForDialect(dialect, fallbackSide) {
    if (dialect === "gitignore") {
      return ".gitignore";
    }
    if (dialect === "dockerignore") {
      return ".dockerignore";
    }
    return fallbackSide;
  }

  async function applyPreset(preset) {
    state.activePresetId = preset.id;
    dom.leftEditor.value = preset.left;
    dom.rightEditor.value = preset.right;
    dom.leftDialect.value = preset.left_dialect;
    dom.rightDialect.value = preset.right_dialect;
    dom.leftLabel.textContent = defaultLabelForDialect(preset.left_dialect, "Left");
    dom.rightLabel.textContent = defaultLabelForDialect(preset.right_dialect, "Right");
    dom.explainPathInput.value = preset.sample_path || "";

    renderPresetButtons();
    updateGutter("left");
    updateGutter("right");

    await runAllAnalysis(preset.sample_path || null);
  }

  async function runAllAnalysis(preferredSamplePath) {
    cancelAutoAnalysis();
    clearError();
    dom.runAllBtn.disabled = true;

    try {
      await Promise.all([
        runDiff(preferredSamplePath || null),
        runLint("left"),
        runLint("right"),
      ]);
    } finally {
      dom.runAllBtn.disabled = false;
    }
  }

  async function runDiff(preferredSamplePath) {
    const seq = ++state.seq.diff;
    ++state.seq.explain;
    ++state.seq.graph;
    state.rulesetGraphs.left_dfa = null;
    state.rulesetGraphs.right_dfa = null;

    const payload = {
      left: dom.leftEditor.value,
      right: dom.rightEditor.value,
      left_dialect: dom.leftDialect.value,
      right_dialect: dom.rightDialect.value,
      limit: readNumericSetting(dom.limitInput, 5, 1, 50),
      max_states: readNumericSetting(dom.maxStatesInput, 100000, 1, 500000),
      max_nodes: MAX_GRAPH_NODES,
      strict: dom.strictToggle.checked,
    };

    try {
      const data = await apiRequest("/api/diff", "POST", payload);
      if (seq !== state.seq.diff) {
        return;
      }
      state.diffResponse = data;
      renderDiffReport(data);

      const onlyLeft = data.only_left_witnesses || [];
      const onlyRight = data.only_right_witnesses || [];
      const matchingLeft = preferredSamplePath
        ? onlyLeft.find((w) => w.path === preferredSamplePath)
        : null;
      const matchingRight = preferredSamplePath
        ? onlyRight.find((w) => w.path === preferredSamplePath)
        : null;

      if (matchingLeft) {
        selectWitness(matchingLeft, "only_left", false);
      } else if (matchingRight) {
        selectWitness(matchingRight, "only_right", false);
      } else if (preferredSamplePath) {
        state.selectedWitness = null;
        renderWitnessLists(data);
        chooseDefaultGraphView(data);
        await runExplain(preferredSamplePath);
      } else if (onlyLeft.length > 0) {
        selectWitness(onlyLeft[0], "only_left", false);
      } else if (onlyRight.length > 0) {
        selectWitness(onlyRight[0], "only_right", false);
      } else {
        state.selectedWitness = null;
        renderWitnessLists(data);
        chooseDefaultGraphView(data);
        const existingPath = dom.explainPathInput.value;
        if (existingPath.length > 0) {
          await runExplain(existingPath);
        } else {
          renderEmptyExplain();
        }
      }
    } catch (err) {
      if (seq !== state.seq.diff) {
        return;
      }
      clearDiffOutput("Diff analysis failed. Fix the error above and re-run.");
      showError(err.code, err.error);
    }
  }

  function clearDiffOutput(reason) {
    const message = reason || "Diff analysis failed. Fix the error above and re-run.";
    ++state.seq.diff;
    state.diffResponse = null;
    state.selectedWitness = null;
    state.rulesetGraphs.left_dfa = null;
    state.rulesetGraphs.right_dfa = null;

    dom.verdictBadge.className = "verdict-title verdict-subset";
    dom.verdictBadge.textContent = "Error";
    dom.verdictSummary.textContent = message;
    dom.diffStats.textContent = "";
    dom.tabCountOnlyLeft.textContent = "0";
    dom.tabCountOnlyRight.textContent = "0";
    dom.automatonTabCount.textContent = "(0)";

    dom.witnessContainer.hidden = true;
    dom.onlyLeftRow.hidden = true;
    dom.onlyRightRow.hidden = true;
    dom.onlyLeftList.replaceChildren();
    dom.onlyRightList.replaceChildren();

    clearExplainOutput("Unavailable due to analysis error.");
    clearGraphOutput("Unavailable due to analysis error.");
  }

  function chooseDefaultGraphView(data) {
    const leftNodes = data.graphs && data.graphs.only_left ? data.graphs.only_left.nodes.length : 0;
    const rightNodes =
      data.graphs && data.graphs.only_right ? data.graphs.only_right.nodes.length : 0;

    if (state.activeGraphView === "left_dfa" || state.activeGraphView === "right_dfa") {
      syncGraphTabs();
      if (state.activeInspectorTab === "automaton") {
        fetchRulesetGraph(state.activeGraphView);
      } else {
        updateAutomatonTabCount(null);
      }
      return;
    }

    if (state.activeGraphView === "only_left" && leftNodes === 0 && rightNodes > 0) {
      state.activeGraphView = "only_right";
    } else if (state.activeGraphView === "only_right" && rightNodes === 0 && leftNodes > 0) {
      state.activeGraphView = "only_left";
    }

    syncGraphTabs();
    renderActiveGraph();
  }

  function renderDiffReport(data) {
    const relation = data.relation;
    const bothEmpty =
      dom.leftEditor.value.length === 0 && dom.rightEditor.value.length === 0;
    dom.verdictBadge.className = "verdict-title";

    if (data.verdict === "equivalent" || relation === "equivalent") {
      dom.verdictBadge.classList.add("verdict-equivalent");
      dom.verdictBadge.textContent = bothEmpty ? "Empty" : "Equivalent";
      dom.verdictSummary.textContent = bothEmpty
        ? "Both rule sets are empty. Paste rules, drop a file, or pick an example above."
        : "Left and Right exclude the exact same set of relative file paths.";
    } else if (relation === "right_subset_of_left") {
      dom.verdictBadge.classList.add("verdict-subset");
      dom.verdictBadge.textContent = "Right ⊂ Left";
      dom.verdictSummary.textContent =
        "Left excludes everything Right excludes, plus extra paths that Right allows.";
    } else if (relation === "left_subset_of_right") {
      dom.verdictBadge.classList.add("verdict-subset");
      dom.verdictBadge.textContent = "Left ⊂ Right";
      dom.verdictSummary.textContent =
        "Right excludes everything Left excludes, plus extra paths that Left allows.";
    } else {
      dom.verdictBadge.classList.add("verdict-incomparable");
      dom.verdictBadge.textContent = "Incomparable";
      dom.verdictSummary.textContent =
        "Each rule set excludes paths that the other allows.";
    }

    const stats = data.stats || {};
    dom.diffStats.textContent =
      String(stats.alphabet_classes ?? 0) +
      " classes, " +
      String(stats.left_states ?? 0) +
      "/" +
      String(stats.right_states ?? 0) +
      " states, " +
      String(stats.elapsed_ms ?? 0) +
      " ms";

    const leftGraphNodes =
      data.graphs && data.graphs.only_left ? data.graphs.only_left.total_live_states : 0;
    const rightGraphNodes =
      data.graphs && data.graphs.only_right ? data.graphs.only_right.total_live_states : 0;
    dom.tabCountOnlyLeft.textContent = String(leftGraphNodes);
    dom.tabCountOnlyRight.textContent = String(rightGraphNodes);

    renderWitnessLists(data);
  }

  function renderWitnessLists(data) {
    const onlyLeft = data.only_left_witnesses || [];
    const onlyRight = data.only_right_witnesses || [];

    if (onlyLeft.length === 0 && onlyRight.length === 0) {
      dom.witnessContainer.hidden = true;
      dom.onlyLeftRow.hidden = true;
      dom.onlyRightRow.hidden = true;
      dom.onlyLeftList.replaceChildren();
      dom.onlyRightList.replaceChildren();
      return;
    }

    dom.witnessContainer.hidden = false;
    dom.onlyLeftRow.hidden = onlyLeft.length === 0;
    dom.onlyRightRow.hidden = onlyRight.length === 0;

    renderDirectionWitnesses(dom.onlyLeftList, onlyLeft, "only_left");
    renderDirectionWitnesses(dom.onlyRightList, onlyRight, "only_right");
  }

  function renderDirectionWitnesses(container, witnesses, direction) {
    if (!witnesses.length) {
      container.replaceChildren();
      return;
    }

    const frag = document.createDocumentFragment();
    witnesses.forEach((witness) => {
      const isSelected =
        state.selectedWitness &&
        state.selectedWitness.direction === direction &&
        state.selectedWitness.path === witness.path;
      const btn = el("button", "witness-link" + (isSelected ? " is-selected" : ""), witness.path);
      btn.type = "button";
      btn.title = "Inspect trace and automaton path for " + witness.path;

      btn.addEventListener("click", () => {
        selectWitness(witness, direction, true);
      });

      frag.appendChild(btn);
    });

    container.replaceChildren(frag);
  }

  function selectWitness(witness, direction, activateExplainTab) {
    ++state.seq.explain;
    ++state.seq.graph;
    state.selectedWitness = { path: witness.path, direction };
    dom.explainPathInput.value = witness.path;

    if (state.diffResponse) {
      renderWitnessLists(state.diffResponse);
    }

    state.explainResponse = {
      path: witness.path,
      left: witness.left_trace,
      right: witness.right_trace,
    };
    renderExplainResponse(state.explainResponse);

    state.activeGraphView = direction;
    syncGraphTabs();
    renderActiveGraph();

    if (activateExplainTab) {
      setInspectorTab("explain");
    }
  }

  async function runExplain(rawPath) {
    const path = typeof rawPath === "string" ? rawPath : "";
    if (path.length === 0) {
      clearExplainOutput("Enter a relative POSIX path above to inspect rule traces.");
      showError("invalid_input", "Enter a relative POSIX path to explain (for example: a/.env).");
      return;
    }

    const seq = ++state.seq.explain;

    try {
      const data = await apiRequest("/api/explain", "POST", {
        left: dom.leftEditor.value,
        right: dom.rightEditor.value,
        left_dialect: dom.leftDialect.value,
        right_dialect: dom.rightDialect.value,
        path,
        strict: dom.strictToggle.checked,
      });

      if (seq !== state.seq.explain) {
        return;
      }

      state.explainResponse = data;
      dom.explainPathInput.value = data.path;
      renderExplainResponse(data);

      if (data.left.excluded !== data.right.excluded) {
        const direction = data.left.excluded ? "only_left" : "only_right";
        ++state.seq.graph;
        state.selectedWitness = { path: data.path, direction };
        if (state.diffResponse) {
          renderWitnessLists(state.diffResponse);
        }
        state.activeGraphView = direction;
        syncGraphTabs();
        renderActiveGraph();
      } else if (state.selectedWitness && state.selectedWitness.path !== data.path) {
        state.selectedWitness = null;
        if (state.diffResponse) {
          renderWitnessLists(state.diffResponse);
        }
        renderActiveGraph();
      }
    } catch (err) {
      if (seq !== state.seq.explain) {
        return;
      }
      clearExplainOutput("Path trace failed. Fix the error above and re-run.");
      showError(err.code, err.error);
    }
  }

  function clearExplainOutput(message) {
    ++state.seq.explain;
    const hadSelectedWitness = state.selectedWitness !== null;
    state.explainResponse = null;
    state.selectedWitness = null;

    if (hadSelectedWitness && state.diffResponse) {
      renderWitnessLists(state.diffResponse);
      renderActiveGraph();
    }

    dom.explainActiveBar.hidden = true;
    dom.explainActivePath.textContent = "";
    dom.explainLeftDialect.textContent = dom.leftDialect.value;
    dom.explainRightDialect.textContent = dom.rightDialect.value;
    dom.explainLeftVerdict.className = "verdict-word";
    dom.explainLeftVerdict.textContent = "None";
    dom.explainRightVerdict.className = "verdict-word";
    dom.explainRightVerdict.textContent = "None";
    dom.explainLeftBody.replaceChildren(el("div", "empty-row", message));
    dom.explainRightBody.replaceChildren(el("div", "empty-row", message));
  }

  function renderEmptyExplain() {
    clearExplainOutput("Select a counterexample above or enter a relative path to trace.");
  }

  function renderExplainResponse(resp) {
    dom.explainActiveBar.hidden = false;
    dom.explainActivePath.textContent = resp.path;

    const disagree = resp.left.excluded !== resp.right.excluded;
    dom.explainAgreementBadge.className =
      "path-agreement " + (disagree ? "is-disagree" : "is-agree");
    dom.explainAgreementBadge.textContent = disagree
      ? resp.left.excluded
        ? "Left excludes, Right includes"
        : "Right excludes, Left includes"
      : resp.left.excluded
        ? "Both exclude"
        : "Both include";

    renderSingleTrace(
      resp.left,
      dom.explainLeftDialect,
      dom.explainLeftVerdict,
      dom.explainLeftBody
    );
    renderSingleTrace(
      resp.right,
      dom.explainRightDialect,
      dom.explainRightVerdict,
      dom.explainRightBody
    );
  }

  function renderSingleTrace(report, dialectEl, verdictEl, bodyEl) {
    dialectEl.textContent = report.dialect;
    verdictEl.className =
      "verdict-word " + (report.excluded ? "is-excluded" : "is-included");
    verdictEl.textContent = report.excluded ? "Excluded" : "Included";

    const frag = document.createDocumentFragment();

    if (report.pruned_ancestor) {
      frag.appendChild(
        el(
          "div",
          "note-row is-pruned",
          "Git pruned directory " +
            report.pruned_ancestor.dir +
            "/ at line " +
            String(report.pruned_ancestor.rule.line) +
            " (" +
            report.pruned_ancestor.rule.raw +
            "), so later negations inside it are unreachable."
        )
      );
    }

    const decisiveRow = el("div", "note-row");
    if (report.decisive_rule) {
      decisiveRow.appendChild(el("span", null, "Decisive rule: line " + String(report.decisive_rule.line) + " "));
      decisiveRow.appendChild(el("code", "inline-code", report.decisive_rule.raw));
    } else {
      decisiveRow.textContent = "Decisive rule: none matched (included by default).";
    }
    frag.appendChild(decisiveRow);

    const steps = report.steps || [];
    if (!steps.length) {
      frag.appendChild(el("div", "empty-row", "No rules matched this path or its ancestors."));
      bodyEl.replaceChildren(frag);
      return;
    }

    const list = el("ol", "trace-list");
    for (const step of steps) {
      const skipped = step.effect === "skipped_pruned_ancestor";
      const row = el("li", "trace-row" + (skipped ? " is-skipped" : ""));

      row.appendChild(el("span", "trace-line", "L" + String(step.line)));

      const main = el("div", "trace-main");
      const top = el("div", "trace-top");
      top.appendChild(el("code", "trace-pattern", step.raw));

      const eff = describeStepEffect(step);
      top.appendChild(el("span", "trace-effect " + eff.cls, eff.label));

      if (step.matched_path) {
        top.appendChild(el("span", "mono-dim", "on " + step.matched_path));
      }

      main.appendChild(top);
      main.appendChild(el("div", "trace-note", step.note));
      row.appendChild(main);
      list.appendChild(row);
    }

    frag.appendChild(list);
    bodyEl.replaceChildren(frag);
  }

  function describeStepEffect(step) {
    if (step.effect === "prune_ancestor") {
      return { label: "prunes ancestor", cls: "eff-exclude" };
    }
    if (step.effect === "skipped_pruned_ancestor") {
      return step.negated
        ? { label: "unreachable negation", cls: "eff-warn" }
        : { label: "unreachable (pruned)", cls: "eff-warn" };
    }
    if (step.effect === "include") {
      return { label: "includes", cls: "eff-include" };
    }
    return { label: "excludes", cls: "eff-exclude" };
  }

  async function runLint(side) {
    const isLeft = side === "left";
    const seqKey = isLeft ? "lintLeft" : "lintRight";
    const seq = ++state.seq[seqKey];

    const payload = {
      content: isLeft ? dom.leftEditor.value : dom.rightEditor.value,
      dialect: isLeft ? dom.leftDialect.value : dom.rightDialect.value,
      max_states: readNumericSetting(dom.maxStatesInput, 100000, 1, 500000),
      strict: dom.strictToggle.checked,
    };

    try {
      const report = await apiRequest("/api/lint", "POST", payload);
      if (seq !== state.seq[seqKey]) {
        return;
      }

      if (isLeft) {
        state.lintLeft = report;
      } else {
        state.lintRight = report;
      }

      renderLintReport(side, report);
      updateLinterTabCount();
      updateGutter(side);
    } catch (err) {
      if (seq !== state.seq[seqKey]) {
        return;
      }
      clearLintOutput(side, "Lint failed. Fix the error above and re-run.");
      showError(err.code, err.error);
    }
  }

  function clearLintOutput(side, message) {
    const isLeft = side === "left";
    const seqKey = isLeft ? "lintLeft" : "lintRight";
    ++state.seq[seqKey];
    const pill = isLeft ? dom.leftLintPill : dom.rightLintPill;
    const dialectEl = isLeft ? dom.lintLeftDialect : dom.lintRightDialect;
    const summaryEl = isLeft ? dom.lintLeftSummary : dom.lintRightSummary;
    const listEl = isLeft ? dom.lintLeftList : dom.lintRightList;

    if (isLeft) {
      state.lintLeft = null;
    } else {
      state.lintRight = null;
    }

    dialectEl.textContent = isLeft ? dom.leftDialect.value : dom.rightDialect.value;
    pill.className = "btn btn-ghost btn-sm lint-link status-err";
    pill.textContent = "Error";
    summaryEl.textContent = "unavailable";
    listEl.replaceChildren(
      el("div", "empty-row", message || "Lint failed. Fix the error above and re-run.")
    );
    updateLinterTabCount();
    updateGutter(side);
  }

  function updateLinterTabCount() {
    const leftIssues = state.lintLeft && state.lintLeft.issues ? state.lintLeft.issues : [];
    const rightIssues = state.lintRight && state.lintRight.issues ? state.lintRight.issues : [];
    const total = leftIssues.length + rightIssues.length;
    const hasError =
      leftIssues.some((i) => i.severity === "error") ||
      rightIssues.some((i) => i.severity === "error");

    dom.linterTabCount.textContent = "(" + String(total) + ")";
    dom.linterTabCount.className = "tab-count";
    if (hasError) {
      dom.linterTabCount.classList.add("count-err");
    } else if (total > 0) {
      dom.linterTabCount.classList.add("count-warn");
    }
  }

  function renderLintReport(side, report) {
    const isLeft = side === "left";
    const pill = isLeft ? dom.leftLintPill : dom.rightLintPill;
    const dialectEl = isLeft ? dom.lintLeftDialect : dom.lintRightDialect;
    const summaryEl = isLeft ? dom.lintLeftSummary : dom.lintRightSummary;
    const listEl = isLeft ? dom.lintLeftList : dom.lintRightList;

    dialectEl.textContent = report.dialect;
    const issues = report.issues || [];
    const errorCount = issues.filter((i) => i.severity === "error").length;

    if (issues.length === 0) {
      pill.className = "btn btn-ghost btn-sm lint-link status-clean";
      pill.textContent = "Clean";
    } else if (errorCount > 0) {
      pill.className = "btn btn-ghost btn-sm lint-link status-err";
      pill.textContent =
        String(issues.length) + (issues.length === 1 ? " issue" : " issues");
    } else {
      pill.className = "btn btn-ghost btn-sm lint-link status-warn";
      pill.textContent =
        String(issues.length) + (issues.length === 1 ? " issue" : " issues");
    }

    const stats = report.stats || {};
    summaryEl.textContent =
      String(stats.rule_count ?? 0) +
      " rules, " +
      String(stats.final_states ?? 0) +
      " states, " +
      String(stats.elapsed_ms ?? 0) +
      " ms";

    if (issues.length === 0) {
      listEl.replaceChildren(
        el("div", "note-row is-clean", "Clean: 0 issues. All rules are live and reachable.")
      );
      return;
    }

    const list = el("ul", "diag-list");
    for (const issue of issues) {
      const row = el("li", "diag-row");
      row.appendChild(el("span", "trace-line", "L" + String(issue.line)));

      const main = el("div", "diag-main");
      const head = el("div", "diag-head");
      head.appendChild(
        el(
          "span",
          "diag-sev " + (issue.severity === "error" ? "sev-err" : "sev-warn"),
          issue.severity
        )
      );
      head.appendChild(
        el("span", "diag-kind", ISSUE_KIND_LABELS[issue.kind] || issue.kind)
      );
      if (issue.raw) {
        head.appendChild(el("code", "inline-code", issue.raw));
      }
      main.appendChild(head);
      main.appendChild(el("div", "diag-msg", issue.message));

      if (issue.witness) {
        const wRow = el("div", "diag-witness");
        wRow.appendChild(el("span", null, "Witness:"));
        const btn = el("button", "inline-link", issue.witness);
        btn.type = "button";
        btn.title = "Explain " + issue.witness + " in the Explain path tab";
        btn.addEventListener("click", () => {
          clearError();
          dom.explainPathInput.value = issue.witness;
          setInspectorTab("explain");
          runExplain(issue.witness);
        });
        wRow.appendChild(btn);
        main.appendChild(wRow);
      }

      row.appendChild(main);
      list.appendChild(row);
    }

    listEl.replaceChildren(list);
  }

  function syncGraphTabs() {
    dom.graphTabs.querySelectorAll(".seg-btn").forEach((btn) => {
      const active = btn.dataset.view === state.activeGraphView;
      btn.classList.toggle("is-active", active);
      btn.setAttribute("aria-selected", active ? "true" : "false");
    });
  }

  function syncGraphModeTabs() {
    dom.graphModeTabs.querySelectorAll(".seg-btn").forEach((btn) => {
      btn.classList.toggle("is-active", btn.dataset.mode === state.graphDisplayMode);
    });
  }

  function updateAutomatonTabCount(graph) {
    if (!graph) {
      dom.automatonTabCount.textContent = "(0)";
      return;
    }
    dom.automatonTabCount.textContent = graph.truncated
      ? "(" + String(graph.nodes.length) + "/" + String(graph.total_live_states) + ")"
      : "(" + String(graph.total_live_states) + ")";
  }

  async function selectGraphView(view) {
    ++state.seq.graph;
    state.activeGraphView = view;
    syncGraphTabs();

    if ((view === "left_dfa" || view === "right_dfa") && !state.rulesetGraphs[view]) {
      await fetchRulesetGraph(view);
      return;
    }

    renderActiveGraph();
  }

  async function fetchRulesetGraph(view) {
    const isLeft = view === "left_dfa";
    const seq = ++state.seq.graph;
    dom.graphMeta.textContent = "Compiling " + (isLeft ? "Left" : "Right") + " DFA...";

    try {
      const data = await apiRequest("/api/graph", "POST", {
        content: isLeft ? dom.leftEditor.value : dom.rightEditor.value,
        dialect: isLeft ? dom.leftDialect.value : dom.rightDialect.value,
        max_states: readNumericSetting(dom.maxStatesInput, 100000, 1, 500000),
        max_nodes: MAX_GRAPH_NODES,
        strict: dom.strictToggle.checked,
      });

      if (seq !== state.seq.graph) {
        return;
      }

      state.rulesetGraphs[view] = data.graph;
      renderActiveGraph();
    } catch (err) {
      if (seq !== state.seq.graph) {
        return;
      }
      state.rulesetGraphs[view] = null;
      clearGraphOutput("Failed to compile automaton graph. Fix the error above and re-run.");
      showError(err.code, err.error);
    }
  }

  function clearGraphOutput(message) {
    ++state.seq.graph;
    state.svgViewBox = null;
    state.svgFitBox = null;
    dom.graphInfoBanner.hidden = true;
    dom.dfaSvg.replaceChildren();
    dom.dfaSvg.classList.remove("mode-witness-focus");
    dom.graphMeta.textContent = "";
    dom.graphInspect.textContent =
      "Hover or click any state or transition for details. Drag to pan, scroll to zoom.";
    updateAutomatonTabCount(null);
    showGraphEmpty("!", message);
  }

  function getActiveGraph() {
    const view = state.activeGraphView;
    if (view === "only_left") {
      return state.diffResponse && state.diffResponse.graphs
        ? state.diffResponse.graphs.only_left
        : null;
    }
    if (view === "only_right") {
      return state.diffResponse && state.diffResponse.graphs
        ? state.diffResponse.graphs.only_right
        : null;
    }
    return state.rulesetGraphs[view] || null;
  }

  function buildWitnessOnlySubgraph(graph, highlight) {
    const witnessNodes = graph.nodes.filter((n) =>
      highlight ? highlight.nodeIds.has(n.id) : Boolean(n.on_witness_path)
    );
    const nodeSet = new Set(witnessNodes.map((n) => n.id));
    const witnessEdges = graph.edges.filter((e) => {
      if (!nodeSet.has(e.from) || !nodeSet.has(e.to)) {
        return false;
      }
      const key = String(e.from) + "->" + String(e.to);
      return highlight ? highlight.edgeChars.has(key) : Boolean(e.on_witness_path);
    });

    if (witnessNodes.length === 0) {
      return graph;
    }

    return {
      ...graph,
      nodes: witnessNodes,
      edges: witnessEdges,
    };
  }

  function renderActiveGraph() {
    const graph = getActiveGraph();
    updateAutomatonTabCount(graph);
    dom.graphInspect.textContent =
      "Hover or click any state or transition for details. Drag to pan, scroll to zoom.";

    if (!graph) {
      state.svgViewBox = null;
      state.svgFitBox = null;
      dom.graphInfoBanner.hidden = true;
      dom.dfaSvg.replaceChildren();
      dom.dfaSvg.classList.remove("mode-witness-focus");
      showGraphEmpty("∅", "Run analysis to compile and render the automaton.");
      dom.graphMeta.textContent = "";
      return;
    }

    if (graph.truncated) {
      dom.graphInfoBanner.textContent =
        "Truncated to " +
        String(graph.nodes.length) +
        " of " +
        String(graph.total_live_states) +
        " live states (cap " +
        String(graph.max_nodes) +
        "; " +
        String(graph.total_dfa_states) +
        " total DFA states). Shortest witness states are preserved.";
      dom.graphInfoBanner.hidden = false;
    } else {
      dom.graphInfoBanner.hidden = true;
    }

    if (!graph.nodes.length) {
      state.svgViewBox = null;
      state.svgFitBox = null;
      dom.dfaSvg.replaceChildren();
      dom.dfaSvg.classList.remove("mode-witness-focus");
      dom.graphMeta.textContent =
        "0 live states (" + String(graph.total_dfa_states) + " total) · ∅";
      showGraphEmpty("∅", emptyGraphReason(state.activeGraphView, graph));
      return;
    }

    dom.graphEmpty.hidden = true;

    let highlight = null;
    if (
      state.selectedWitness &&
      state.selectedWitness.direction === state.activeGraphView &&
      state.selectedWitness.path !== graph.shortest_witness
    ) {
      highlight = traceCustomWitness(graph, state.selectedWitness.path);
    }

    const hasWitness = Boolean(
      highlight ||
        graph.shortest_witness ||
        graph.edges.some((e) => e.on_witness_path) ||
        graph.nodes.some((n) => n.on_witness_path)
    );

    const witnessOnly = state.graphDisplayMode === "witness_only" && hasWitness;
    const renderGraph = witnessOnly ? buildWitnessOnlySubgraph(graph, highlight) : graph;
    const useFocusMode = state.graphDisplayMode === "witness_focus" && hasWitness;

    dom.dfaSvg.classList.toggle("mode-witness-focus", useFocusMode);

    const witnessText = highlight
      ? "witness: " + highlight.path
      : graph.shortest_witness
        ? "shortest witness: " + graph.shortest_witness
        : "empty language";

    if (witnessOnly) {
      dom.graphMeta.textContent =
        "Witness spine: " +
        String(renderGraph.nodes.length) +
        " states, " +
        String(renderGraph.edges.length) +
        " edges (of " +
        String(graph.nodes.length) +
        " states, " +
        String(graph.edges.length) +
        " edges) · " +
        witnessText;
    } else {
      dom.graphMeta.textContent =
        String(graph.nodes.length) +
        "/" +
        String(graph.total_live_states) +
        " live states (" +
        String(graph.total_dfa_states) +
        " total), " +
        String(graph.edges.length) +
        " edges · " +
        witnessText;
    }

    renderDfaSvg(renderGraph, highlight, useFocusMode);
  }

  function showGraphEmpty(symbol, message) {
    dom.graphEmpty.hidden = false;
    const frag = document.createDocumentFragment();
    frag.appendChild(el("div", "graph-empty-symbol", symbol));
    frag.appendChild(el("div", null, message));
    dom.graphEmpty.replaceChildren(frag);
  }

  function emptyGraphReason(view, graph) {
    if (graph.truncated && graph.max_nodes === 0) {
      return "Graph node cap is 0; increase max_nodes to display states.";
    }
    if (view === "only_left") {
      return state.diffResponse && state.diffResponse.verdict === "equivalent"
        ? "Empty difference language: both rule sets are proven equivalent."
        : "Empty difference language: Left does not exclude any path that Right allows.";
    }
    if (view === "only_right") {
      return state.diffResponse && state.diffResponse.verdict === "equivalent"
        ? "Empty difference language: both rule sets are proven equivalent."
        : "Empty difference language: Right does not exclude any path that Left allows.";
    }
    return "Empty language: this rule set excludes zero valid relative file paths.";
  }

  function edgeLabelMatchesChar(label, ch) {
    if (!label || !ch || ch.length !== 1) {
      return false;
    }
    if (label === "any") {
      return true;
    }
    if (label === "' '") {
      return ch === " ";
    }
    if (label.length === 1) {
      return label === ch;
    }
    if (label.startsWith("[") && label.endsWith("]") && label.length >= 3) {
      const negated = label[1] === "^";
      const body = negated ? label.slice(2, -1) : label.slice(1, -1);
      const matched = charClassBodyMatches(body, ch);
      return negated ? !matched : matched;
    }
    return false;
  }

  function charClassBodyMatches(body, ch) {
    const tokens = [];
    for (let i = 0; i < body.length; i += 1) {
      if (body[i] === "\\" && i + 1 < body.length) {
        const next = body[i + 1];
        tokens.push({ ch: next === "s" ? " " : next, escaped: true });
        i += 1;
      } else {
        tokens.push({ ch: body[i], escaped: false });
      }
    }

    const code = ch.charCodeAt(0);
    for (let i = 0; i < tokens.length; i += 1) {
      if (
        i + 2 < tokens.length &&
        tokens[i + 1].ch === "-" &&
        !tokens[i + 1].escaped
      ) {
        const lo = tokens[i].ch.charCodeAt(0);
        const hi = tokens[i + 2].ch.charCodeAt(0);
        if (code >= lo && code <= hi) {
          return true;
        }
        i += 2;
      } else if (tokens[i].ch === ch) {
        return true;
      }
    }
    return false;
  }

  function traceCustomWitness(graph, path) {
    if (graph.start === null || graph.start === undefined || !path) {
      return null;
    }

    const outgoing = new Map();
    for (const edge of graph.edges) {
      if (!outgoing.has(edge.from)) {
        outgoing.set(edge.from, []);
      }
      outgoing.get(edge.from).push(edge);
    }

    const nodeById = new Map(graph.nodes.map((n) => [n.id, n]));
    let cur = graph.start;
    const nodeIds = new Set([cur]);
    const edgeChars = new Map();

    for (let i = 0; i < path.length; i += 1) {
      const ch = path[i];
      const candidates = outgoing.get(cur) || [];
      const match = candidates.find((edge) => edgeLabelMatchesChar(edge.label, ch));
      if (!match) {
        return null;
      }
      const key = String(match.from) + "->" + String(match.to);
      if (!edgeChars.has(key)) {
        edgeChars.set(key, ch);
      }
      cur = match.to;
      nodeIds.add(cur);
    }

    const finalNode = nodeById.get(cur);
    if (!finalNode || !finalNode.is_accepting) {
      return null;
    }

    return { path, nodeIds, edgeChars };
  }

  function computeLayeredLayout(graph, highlight) {
    const columns = new Map();
    const predecessors = new Map();

    for (const node of graph.nodes) {
      if (!columns.has(node.depth)) {
        columns.set(node.depth, []);
      }
      columns.get(node.depth).push(node);
      predecessors.set(node.id, []);
    }

    const nodeById = new Map(graph.nodes.map((n) => [n.id, n]));
    for (const edge of graph.edges) {
      const fromNode = nodeById.get(edge.from);
      const toNode = nodeById.get(edge.to);
      if (fromNode && toNode && fromNode.depth < toNode.depth) {
        predecessors.get(toNode.id).push(fromNode.id);
      }
    }

    const positions = new Map();
    const sortedDepths = Array.from(columns.keys()).sort((a, b) => a - b);

    sortedDepths.forEach((depth, colIdx) => {
      const colNodes = columns.get(depth);
      const x = colIdx * COL_GAP;

      const isSpine = (node) =>
        highlight ? highlight.nodeIds.has(node.id) : Boolean(node.on_witness_path);

      const barycenter = (node) => {
        const preds = predecessors.get(node.id) || [];
        let sum = 0;
        let count = 0;
        for (const pid of preds) {
          const p = positions.get(pid);
          if (p) {
            sum += p.y;
            count += 1;
          }
        }
        return count > 0 ? sum / count : 0;
      };

      const spineNodes = colNodes.filter(isSpine).sort((a, b) => a.id - b.id);
      const otherNodes = colNodes
        .filter((n) => !isSpine(n))
        .sort((a, b) => {
          const diff = barycenter(a) - barycenter(b);
          return Math.abs(diff) > 0.01 ? diff : a.id - b.id;
        });

      if (spineNodes.length === 1) {
        positions.set(spineNodes[0].id, { x, y: 0, col: colIdx });
        let above = -1;
        let below = 1;
        for (let i = 0; i < otherNodes.length; i += 1) {
          const node = otherNodes[i];
          const b = barycenter(node);
          let slot;
          if (b < -1) {
            slot = above--;
          } else if (b > 1) {
            slot = below++;
          } else if (Math.abs(above) <= below) {
            slot = above--;
          } else {
            slot = below++;
          }
          positions.set(node.id, { x, y: slot * ROW_GAP, col: colIdx });
        }
      } else {
        const ordered = spineNodes.concat(otherNodes);
        const mid = (ordered.length - 1) / 2;
        ordered.forEach((node, idx) => {
          positions.set(node.id, { x, y: (idx - mid) * ROW_GAP, col: colIdx });
        });
      }
    });

    return { positions };
  }

  function formatCompactEdgeLabel(edge, activeWitnessChar) {
    const raw = edge.label || "";
    const clipped = raw.length > 11 ? raw.slice(0, 10) + "…" : raw;
    if (activeWitnessChar && activeWitnessChar !== raw) {
      const shortClass = raw.length > 7 ? raw.slice(0, 6) + "…" : raw;
      return activeWitnessChar + " · " + shortClass;
    }
    return clipped;
  }

  function renderDfaSvg(graph, highlight, useFocusMode) {
    const svg = dom.dfaSvg;
    svg.replaceChildren();

    const { positions } = computeLayeredLayout(graph, highlight);
    const edgeSet = new Set(graph.edges.map((e) => String(e.from) + "->" + String(e.to)));
    const edgesByNode = new Map();

    let minX = Infinity;
    let maxX = -Infinity;
    let minY = Infinity;
    let maxY = -Infinity;

    function expandBounds(x, y, padX, padY) {
      minX = Math.min(minX, x - padX);
      maxX = Math.max(maxX, x + padX);
      minY = Math.min(minY, y - padY);
      maxY = Math.max(maxY, y + padY);
    }

    for (const node of graph.nodes) {
      const p = positions.get(node.id);
      if (p) {
        expandBounds(p.x, p.y, node.is_start ? 74 : 42, 46);
      }
      edgesByNode.set(node.id, []);
    }

    const defs = svgEl("defs");
    defs.appendChild(createArrowMarker("arrow-normal", "var(--svg-edge)"));
    defs.appendChild(createArrowMarker("arrow-witness", "var(--witness)"));
    defs.appendChild(createArrowMarker("arrow-start", "var(--ink)"));
    svg.appendChild(defs);

    const edgesLayer = svgEl("g", { class: "dfa-edges-layer" });
    const witnessEdgesLayer = svgEl("g", { class: "dfa-witness-edges-layer" });
    const nodesLayer = svgEl("g", { class: "dfa-nodes-layer" });

    if (graph.start !== null && graph.start !== undefined) {
      const startPos = positions.get(graph.start);
      if (startPos) {
        const startX = startPos.x - 58;
        const endX = startPos.x - NODE_RADIUS - 6;
        const startGroup = svgEl("g", { class: "dfa-start-entry" });
        startGroup.appendChild(
          svgEl("line", {
            x1: startX,
            y1: startPos.y,
            x2: endX,
            y2: startPos.y,
            class: "dfa-start-arrow",
            "marker-end": "url(#arrow-start)",
          })
        );
        startGroup.appendChild(
          svgEl(
            "text",
            {
              x: (startX + endX) / 2,
              y: startPos.y - 9,
              class: "dfa-start-text",
            },
            "start"
          )
        );
        edgesLayer.appendChild(startGroup);
      }
    }

    for (const edge of graph.edges) {
      const p1 = positions.get(edge.from);
      const p2 = positions.get(edge.to);
      if (!p1 || !p2) {
        continue;
      }

      const key = String(edge.from) + "->" + String(edge.to);
      const reverseKey = String(edge.to) + "->" + String(edge.from);
      const isBidirectional = edge.from !== edge.to && edgeSet.has(reverseKey);
      const isWitness = highlight
        ? highlight.edgeChars.has(key)
        : Boolean(edge.on_witness_path);
      const activeWitnessChar = highlight
        ? highlight.edgeChars.get(key) || null
        : edge.witness_char || null;

      const geom = computeEdgeGeometry(edge, p1, p2, isBidirectional);
      expandBounds(geom.labelX, geom.labelY, 44, 24);

      const group = svgEl("g", {
        class: "dfa-edge-group" + (isWitness ? " is-witness" : ""),
      });

      const inspectLine =
        "q" +
        String(edge.from) +
        " → q" +
        String(edge.to) +
        " · label " +
        edge.label +
        (activeWitnessChar ? " · witness '" + activeWitnessChar + "'" : "") +
        " · classes [" +
        (edge.class_ids || []).join(", ") +
        "]";

      const titleLines = [
        "Transition q" + String(edge.from) + " -> q" + String(edge.to),
        "Label: " + edge.label,
        "Classes: [" + (edge.class_ids || []).join(", ") + "]",
      ];
      if (activeWitnessChar) {
        titleLines.push("Witness char: " + activeWitnessChar);
      }
      group.appendChild(svgEl("title", null, titleLines.join("\n")));

      group.appendChild(svgEl("path", { d: geom.d, class: "dfa-edge-hit" }));
      group.appendChild(
        svgEl("path", {
          d: geom.d,
          class: "dfa-edge-path" + (isWitness ? " is-witness" : ""),
          "marker-end": isWitness ? "url(#arrow-witness)" : "url(#arrow-normal)",
        })
      );

      const displayLabel = formatCompactEdgeLabel(edge, isWitness ? activeWitnessChar : null);
      const pillWidth = Math.max(22, Math.ceil(displayLabel.length * 7.1 + 12));
      const pillHeight = 18;

      const labelGroup = svgEl("g", { class: "dfa-edge-label-group" });
      labelGroup.appendChild(
        svgEl("rect", {
          x: geom.labelX - pillWidth / 2,
          y: geom.labelY - pillHeight / 2,
          width: pillWidth,
          height: pillHeight,
          rx: 5,
          class: "dfa-edge-label-bg" + (isWitness ? " is-witness" : ""),
        })
      );
      labelGroup.appendChild(
        svgEl(
          "text",
          {
            x: geom.labelX,
            y: geom.labelY,
            class: "dfa-edge-label" + (isWitness ? " is-witness" : ""),
          },
          displayLabel
        )
      );
      group.appendChild(labelGroup);

      group.addEventListener("pointerenter", () => {
        dom.graphInspect.textContent = inspectLine;
      });
      group.addEventListener("click", () => {
        dom.graphInspect.textContent = inspectLine;
      });

      const fromList = edgesByNode.get(edge.from);
      if (fromList) {
        fromList.push(group);
      }
      if (edge.to !== edge.from) {
        const toList = edgesByNode.get(edge.to);
        if (toList) {
          toList.push(group);
        }
      }

      if (isWitness) {
        witnessEdgesLayer.appendChild(group);
      } else {
        edgesLayer.appendChild(group);
      }
    }

    for (const node of graph.nodes) {
      const p = positions.get(node.id);
      if (!p) {
        continue;
      }

      const isWitness = highlight
        ? highlight.nodeIds.has(node.id)
        : Boolean(node.on_witness_path);

      const group = svgEl("g", {
        class: "dfa-node-group" + (isWitness ? " is-witness" : ""),
      });

      const roleParts = [];
      if (node.is_start) {
        roleParts.push("start");
      }
      if (node.is_accepting) {
        roleParts.push("accepting");
      }
      if (isWitness) {
        roleParts.push("witness path");
      }

      const tooltip =
        "State q" +
        String(node.id) +
        " (DFA #" +
        String(node.dfa_state) +
        ", depth " +
        String(node.depth) +
        (roleParts.length ? ", " + roleParts.join(", ") : "") +
        ")";
      group.appendChild(svgEl("title", null, tooltip));

      let outerClass = "dfa-node-outer";
      if (node.is_start) {
        outerClass += " is-start";
      }
      if (node.is_accepting) {
        outerClass += " is-accepting";
      }
      if (isWitness) {
        outerClass += " is-witness";
      }

      group.appendChild(
        svgEl("circle", {
          cx: p.x,
          cy: p.y,
          r: NODE_RADIUS,
          class: outerClass,
        })
      );

      if (node.is_accepting) {
        group.appendChild(
          svgEl("circle", {
            cx: p.x,
            cy: p.y,
            r: ACCEPT_INNER_RADIUS,
            class: "dfa-node-inner" + (isWitness ? " is-witness" : ""),
          })
        );
      }

      group.appendChild(
        svgEl(
          "text",
          {
            x: p.x,
            y: p.y,
            class: "dfa-node-label",
          },
          "q" + String(node.id)
        )
      );

      group.addEventListener("pointerenter", () => {
        dom.graphInspect.textContent = tooltip;
        if (useFocusMode) {
          const incident = edgesByNode.get(node.id) || [];
          incident.forEach((edgeGroup) => edgeGroup.classList.add("is-revealed"));
        }
      });

      group.addEventListener("pointerleave", () => {
        if (useFocusMode) {
          const incident = edgesByNode.get(node.id) || [];
          incident.forEach((edgeGroup) => edgeGroup.classList.remove("is-revealed"));
        }
      });

      group.addEventListener("click", () => {
        dom.graphInspect.textContent = tooltip;
      });

      nodesLayer.appendChild(group);
    }

    svg.appendChild(edgesLayer);
    svg.appendChild(witnessEdgesLayer);
    svg.appendChild(nodesLayer);

    const width = Math.max(320, maxX - minX);
    const height = Math.max(190, maxY - minY);
    state.svgFitBox = { x: minX, y: minY, w: width, h: height };
    state.svgViewBox = { x: minX, y: minY, w: width, h: height };
    applySvgViewBox();
  }

  function createArrowMarker(id, fillColor) {
    const marker = svgEl("marker", {
      id,
      viewBox: "0 0 10 8",
      refX: 8.5,
      refY: 4,
      markerWidth: 7,
      markerHeight: 6,
      orient: "auto",
      markerUnits: "strokeWidth",
    });
    marker.appendChild(
      svgEl("path", {
        d: "M 0 0.8 L 9 4 L 0 7.2 z",
        fill: fillColor,
      })
    );
    return marker;
  }

  function computeEdgeGeometry(edge, p1, p2, isBidirectional) {
    if (edge.from === edge.to) {
      const dir = p1.y > 0 ? 1 : -1;
      const sx = p1.x - 10;
      const sy = p1.y + dir * (NODE_RADIUS - 2);
      const ex = p1.x + 11;
      const ey = p1.y + dir * (NODE_RADIUS + 2);
      const c1x = p1.x - 30;
      const c1y = p1.y + dir * 68;
      const c2x = p1.x + 30;
      const c2y = p1.y + dir * 68;

      return {
        d:
          "M " +
          fmt(sx) +
          " " +
          fmt(sy) +
          " C " +
          fmt(c1x) +
          " " +
          fmt(c1y) +
          ", " +
          fmt(c2x) +
          " " +
          fmt(c2y) +
          ", " +
          fmt(ex) +
          " " +
          fmt(ey),
        labelX: p1.x,
        labelY: p1.y + dir * 58,
      };
    }

    const dx = p2.x - p1.x;
    const dy = p2.y - p1.y;
    const dist = Math.hypot(dx, dy) || 1;
    const ux = dx / dist;
    const uy = dy / dist;
    const nx = -uy;
    const ny = ux;

    const colSpan = p2.col - p1.col;
    let curveOffset = 0;

    if (isBidirectional) {
      curveOffset = 28;
    } else if (colSpan === 0) {
      curveOffset = dy > 0 ? 30 : -30;
    } else if (colSpan < 0) {
      const span = Math.abs(colSpan);
      curveOffset = -(40 + Math.min(span, 6) * 16);
    } else if (colSpan > 1) {
      curveOffset = -(36 + Math.min(colSpan, 6) * 15);
    }

    if (Math.abs(curveOffset) < 1) {
      const sx = p1.x + ux * (NODE_RADIUS + 1);
      const sy = p1.y + uy * (NODE_RADIUS + 1);
      const ex = p2.x - ux * (NODE_RADIUS + 5);
      const ey = p2.y - uy * (NODE_RADIUS + 5);
      return {
        d: "M " + fmt(sx) + " " + fmt(sy) + " L " + fmt(ex) + " " + fmt(ey),
        labelX: (sx + ex) / 2,
        labelY: (sy + ey) / 2 - 12,
      };
    }

    const midX = (p1.x + p2.x) / 2;
    const midY = (p1.y + p2.y) / 2;
    const cx = midX + nx * curveOffset * 1.45;
    const cy = midY + ny * curveOffset * 1.45;

    const sdx = cx - p1.x;
    const sdy = cy - p1.y;
    const sLen = Math.hypot(sdx, sdy) || 1;
    const sx = p1.x + (sdx / sLen) * (NODE_RADIUS + 1);
    const sy = p1.y + (sdy / sLen) * (NODE_RADIUS + 1);

    const edx = p2.x - cx;
    const edy = p2.y - cy;
    const eLen = Math.hypot(edx, edy) || 1;
    const ex = p2.x - (edx / eLen) * (NODE_RADIUS + 5);
    const ey = p2.y - (edy / eLen) * (NODE_RADIUS + 5);

    const labelX = 0.25 * sx + 0.5 * cx + 0.25 * ex;
    const labelY = 0.25 * sy + 0.5 * cy + 0.25 * ey;

    return {
      d:
        "M " +
        fmt(sx) +
        " " +
        fmt(sy) +
        " Q " +
        fmt(cx) +
        " " +
        fmt(cy) +
        ", " +
        fmt(ex) +
        " " +
        fmt(ey),
      labelX,
      labelY,
    };
  }

  function fmt(num) {
    return Number(num).toFixed(1);
  }

  function applySvgViewBox() {
    if (!state.svgViewBox) {
      return;
    }
    const vb = state.svgViewBox;
    dom.dfaSvg.setAttribute(
      "viewBox",
      fmt(vb.x) + " " + fmt(vb.y) + " " + fmt(vb.w) + " " + fmt(vb.h)
    );
  }

  function zoomSvg(factor) {
    if (!state.svgViewBox || !state.svgFitBox) {
      return;
    }
    const vb = state.svgViewBox;
    const fit = state.svgFitBox;
    const nextW = Math.max(fit.w * 0.25, Math.min(fit.w * 3.5, vb.w * factor));
    const nextH = (nextW / vb.w) * vb.h;
    const cx = vb.x + vb.w / 2;
    const cy = vb.y + vb.h / 2;
    state.svgViewBox = {
      x: cx - nextW / 2,
      y: cy - nextH / 2,
      w: nextW,
      h: nextH,
    };
    applySvgViewBox();
  }

  function resetSvgZoom() {
    if (!state.svgFitBox) {
      return;
    }
    state.svgViewBox = {
      x: state.svgFitBox.x,
      y: state.svgFitBox.y,
      w: state.svgFitBox.w,
      h: state.svgFitBox.h,
    };
    applySvgViewBox();
  }

  function setupSvgInteractions() {
    dom.dfaSvg.addEventListener("pointerdown", (ev) => {
      if (ev.button !== 0 || !state.svgViewBox) {
        return;
      }
      if (ev.target.closest(".dfa-node-group, .dfa-edge-group")) {
        return;
      }
      state.panning = {
        pointerId: ev.pointerId,
        startX: ev.clientX,
        startY: ev.clientY,
        originBox: { ...state.svgViewBox },
      };
      dom.dfaSvg.classList.add("is-panning");
      dom.dfaSvg.setPointerCapture(ev.pointerId);
    });

    dom.dfaSvg.addEventListener("pointermove", (ev) => {
      if (!state.panning || !state.svgViewBox) {
        return;
      }
      const rect = dom.dfaSvg.getBoundingClientRect();
      if (rect.width <= 0 || rect.height <= 0) {
        return;
      }
      const scaleX = state.panning.originBox.w / rect.width;
      const scaleY = state.panning.originBox.h / rect.height;
      const dx = (ev.clientX - state.panning.startX) * scaleX;
      const dy = (ev.clientY - state.panning.startY) * scaleY;
      state.svgViewBox = {
        x: state.panning.originBox.x - dx,
        y: state.panning.originBox.y - dy,
        w: state.panning.originBox.w,
        h: state.panning.originBox.h,
      };
      applySvgViewBox();
    });

    function endPan(ev) {
      if (!state.panning) {
        return;
      }
      if (dom.dfaSvg.hasPointerCapture(ev.pointerId)) {
        dom.dfaSvg.releasePointerCapture(ev.pointerId);
      }
      state.panning = null;
      dom.dfaSvg.classList.remove("is-panning");
    }

    dom.dfaSvg.addEventListener("pointerup", endPan);
    dom.dfaSvg.addEventListener("pointercancel", endPan);

    dom.dfaSvg.addEventListener(
      "wheel",
      (ev) => {
        if (!state.svgViewBox) {
          return;
        }
        ev.preventDefault();
        zoomSvg(ev.deltaY > 0 ? 1.12 : 0.89);
      },
      { passive: false }
    );
  }

  function setupThemeToggle() {
    const root = document.documentElement;
    const stored = (() => {
      try {
        return window.localStorage.getItem("pathproof_theme");
      } catch (_err) {
        return null;
      }
    })();

    if (stored === "light" || stored === "dark") {
      root.setAttribute("data-theme", stored);
    }

    function syncLabel() {
      const explicit = root.getAttribute("data-theme");
      const prefersDark =
        window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
      const isDark = explicit ? explicit === "dark" : prefersDark;
      dom.themeToggle.textContent = isDark ? "Light" : "Dark";
    }

    syncLabel();

    dom.themeToggle.addEventListener("click", () => {
      const explicit = root.getAttribute("data-theme");
      const prefersDark =
        window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
      const currentlyDark = explicit ? explicit === "dark" : prefersDark;
      const next = currentlyDark ? "light" : "dark";
      root.setAttribute("data-theme", next);
      try {
        window.localStorage.setItem("pathproof_theme", next);
      } catch (_err) {
        // Ignore storage errors in private browsing modes.
      }
      syncLabel();
    });
  }

  function bindEvents() {
    dom.errorDismiss.addEventListener("click", clearError);
    dom.runAllBtn.addEventListener("click", () => {
      setSettingsOpen(false);
      runAllAnalysis(null);
    });

    dom.settingsToggle.addEventListener("click", (ev) => {
      ev.stopPropagation();
      setSettingsOpen(dom.settingsPopover.hidden);
    });

    document.addEventListener("click", (ev) => {
      if (
        !dom.settingsPopover.hidden &&
        !dom.settingsPopover.contains(ev.target) &&
        ev.target !== dom.settingsToggle
      ) {
        setSettingsOpen(false);
      }
    });

    document.addEventListener("keydown", (ev) => {
      if (ev.key === "Escape" && !dom.settingsPopover.hidden) {
        setSettingsOpen(false);
        dom.settingsToggle.focus();
      }
      if ((ev.metaKey || ev.ctrlKey) && ev.key === "Enter") {
        ev.preventDefault();
        setSettingsOpen(false);
        runAllAnalysis(null);
      }
    });

    dom.inspectorTabs.forEach((btn) => {
      btn.addEventListener("click", () => {
        const tab = btn.dataset.inspectorTab;
        if (tab) {
          setInspectorTab(tab);
        }
      });
    });

    dom.presetButtons.addEventListener("change", () => {
      const selectedId = dom.presetButtons.value;
      if (!selectedId) {
        state.activePresetId = null;
        syncPresetSelection();
        return;
      }
      const preset = state.presets.find((p) => p.id === selectedId);
      if (preset) {
        applyPreset(preset);
      }
    });

    dom.leftLoadBtn.addEventListener("click", () => {
      dom.leftFileInput.click();
    });
    dom.rightLoadBtn.addEventListener("click", () => {
      dom.rightFileInput.click();
    });

    dom.leftFileInput.addEventListener("change", () => {
      const file = dom.leftFileInput.files && dom.leftFileInput.files[0];
      dom.leftFileInput.value = "";
      loadLocalFile("left", file);
    });
    dom.rightFileInput.addEventListener("change", () => {
      const file = dom.rightFileInput.files && dom.rightFileInput.files[0];
      dom.rightFileInput.value = "";
      loadLocalFile("right", file);
    });

    dom.leftClearBtn.addEventListener("click", () => {
      clearEditor("left");
    });
    dom.rightClearBtn.addEventListener("click", () => {
      clearEditor("right");
    });

    dom.leftLintPill.addEventListener("click", () => {
      setInspectorTab("linter");
    });
    dom.rightLintPill.addEventListener("click", () => {
      setInspectorTab("linter");
    });

    dom.swapBtn.addEventListener("click", () => {
      const leftVal = dom.leftEditor.value;
      const leftDial = dom.leftDialect.value;
      const leftLbl = dom.leftLabel.textContent;

      dom.leftEditor.value = dom.rightEditor.value;
      dom.leftDialect.value = dom.rightDialect.value;
      dom.leftLabel.textContent = dom.rightLabel.textContent;

      dom.rightEditor.value = leftVal;
      dom.rightDialect.value = leftDial;
      dom.rightLabel.textContent = leftLbl;

      state.activePresetId = null;
      syncPresetSelection();
      updateGutter("left");
      updateGutter("right");
      runAllAnalysis(null);
    });

    dom.leftEditor.addEventListener("input", () => {
      state.activePresetId = null;
      syncPresetSelection();
      updateGutter("left");
      scheduleAutoAnalysis();
    });
    dom.rightEditor.addEventListener("input", () => {
      state.activePresetId = null;
      syncPresetSelection();
      updateGutter("right");
      scheduleAutoAnalysis();
    });

    function bindDropZone(zone, side) {
      zone.addEventListener("dragover", (ev) => {
        ev.preventDefault();
        zone.classList.add("is-drag-over");
      });
      zone.addEventListener("dragleave", (ev) => {
        if (!zone.contains(ev.relatedTarget)) {
          zone.classList.remove("is-drag-over");
        }
      });
      zone.addEventListener("drop", (ev) => {
        ev.preventDefault();
        zone.classList.remove("is-drag-over");
        const file = ev.dataTransfer && ev.dataTransfer.files && ev.dataTransfer.files[0];
        if (file) {
          loadLocalFile(side, file);
        }
      });
    }

    bindDropZone(dom.leftDropZone, "left");
    bindDropZone(dom.rightDropZone, "right");

    dom.leftEditor.addEventListener("scroll", () => {
      dom.leftGutter.scrollTop = dom.leftEditor.scrollTop;
    });
    dom.rightEditor.addEventListener("scroll", () => {
      dom.rightGutter.scrollTop = dom.rightEditor.scrollTop;
    });

    dom.leftDialect.addEventListener("change", () => {
      state.activePresetId = null;
      syncPresetSelection();
      runAllAnalysis(null);
    });
    dom.rightDialect.addEventListener("change", () => {
      state.activePresetId = null;
      syncPresetSelection();
      runAllAnalysis(null);
    });

    dom.strictToggle.addEventListener("change", () => runAllAnalysis(null));

    dom.explainForm.addEventListener("submit", (ev) => {
      ev.preventDefault();
      clearError();
      runExplain(dom.explainPathInput.value);
    });

    dom.graphTabs.querySelectorAll(".seg-btn").forEach((btn) => {
      btn.addEventListener("click", () => {
        const view = btn.dataset.view;
        if (view) {
          clearError();
          selectGraphView(view);
        }
      });
    });

    dom.graphModeTabs.querySelectorAll(".seg-btn").forEach((btn) => {
      btn.addEventListener("click", () => {
        const mode = btn.dataset.mode;
        if (mode) {
          state.graphDisplayMode = mode;
          syncGraphModeTabs();
          renderActiveGraph();
        }
      });
    });

    dom.zoomInBtn.addEventListener("click", () => zoomSvg(0.82));
    dom.zoomOutBtn.addEventListener("click", () => zoomSvg(1.22));
    dom.zoomFitBtn.addEventListener("click", resetSvgZoom);
    dom.graphExpandBtn.addEventListener("click", () => {
      const expanded = dom.graphStage.classList.toggle("is-expanded");
      dom.graphExpandBtn.textContent = expanded ? "Shorter" : "Taller";
    });
  }

  async function init() {
    setupThemeToggle();
    setupSvgInteractions();
    bindEvents();
    syncGraphModeTabs();
    setInspectorTab("explain");
    updateGutter("left");
    updateGutter("right");

    try {
      const data = await apiRequest("/api/presets", "GET");
      const serverPresets = Array.isArray(data.presets) ? data.presets : [];
      state.presets = serverPresets.concat([EQUIVALENT_PRESET]);

      if (data.initial) {
        state.activePresetId = null;
        dom.leftEditor.value = data.initial.left || "";
        dom.rightEditor.value = data.initial.right || "";
        dom.leftDialect.value = data.initial.left_dialect || "gitignore";
        dom.rightDialect.value = data.initial.right_dialect || "dockerignore";
        dom.leftLabel.textContent =
          data.initial.left_label ||
          defaultLabelForDialect(dom.leftDialect.value, "Left");
        dom.rightLabel.textContent =
          data.initial.right_label ||
          defaultLabelForDialect(dom.rightDialect.value, "Right");
        renderPresetButtons();
        updateGutter("left");
        updateGutter("right");
        await runAllAnalysis(null);
      } else if (state.presets.length > 0) {
        await applyPreset(state.presets[0]);
      } else {
        renderPresetButtons();
      }
    } catch (err) {
      showError(err.code, err.error);
    }
  }

  init();
})();
