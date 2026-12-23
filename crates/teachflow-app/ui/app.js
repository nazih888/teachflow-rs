/* Teachflow local UI — vanilla JS, no external dependencies. */
(function () {
  "use strict";

  const $ = (id) => document.getElementById(id);

  const PHASE_LABELS = {
    idle: "جاهز",
    analyzing: "تحليل الهدف",
    planning: "التخطيط",
    running: "قيد التنفيذ",
    waiting_for_approval: "بانتظار الموافقة",
    waiting_for_user: "بانتظار المستخدم",
    paused: "متوقف مؤقتًا",
    user_control: "تحكم المستخدم",
    completed: "مكتمل",
    failed: "فشل",
    stopped: "متوقف",
  };

  const FACT_LABELS = {
    confirmed: "مؤكد",
    inferred: "مستنتج",
    unknown: "غير معروف",
    conflicting: "متعارض",
    outdated: "قديم",
  };

  const STEP_LABELS = {
    pending: "معلّق",
    in_progress: "قيد التنفيذ",
    completed: "مكتمل",
    failed: "فشل",
    skipped: "متخطى",
    blocked: "محجوب",
    invalidated: "ملغى",
  };

  const BLOCKER_LABELS = {
    authentication: "تسجيل دخول",
    captcha: "تحقق بشري (CAPTCHA)",
    permission: "صلاحية",
    missing_application: "تطبيق/تبويب مفقود",
    missing_information: "معلومة ناقصة",
    unexpected_dialog: "نافذة غير متوقعة",
    network: "شبكة",
    policy: "سياسة",
    other: "أخرى",
  };

  const COMPLETION_LABELS = {
    verified_complete: "مكتمل وموثّق",
    complete_on_claims: "مكتمل، وبعضه غير مؤكد",
    partially_complete: "مكتمل جزئيًا",
    needs_user_input: "يحتاج تدخّل المستخدم",
    blocked: "محجوب",
    failed: "فشل",
    unverified: "غير موثّق",
  };

  const REASON_LABELS = {
    clarification: "توضيح قبل البدء",
    "ask_user:login": "تسجيل الدخول مطلوب",
    "ask_user:captcha": "تحقق بشري مطلوب",
    "ask_user:permission": "صلاحية مطلوبة",
    "ask_user:missing_tab": "تبويب مفقود",
    "ask_user:user_choice": "اختيار المستخدم مطلوب",
    "ask_user:ui_navigation": "مساعدة في التنقل",
    "recovery:ask_user": "إرشاد بعد التعثر",
    "recovery:pause": "تدخل مطلوب",
    "brain:sign_in": "تسجيل الدخول إلى المحادثة",
    "brain:sign_in_optional": "تسجيل الدخول إلى المحادثة",
    "brain:challenge": "تحقق بشري في المحادثة",
    "brain:usage_limit": "المحادثة متوقفة مؤقتًا",
  };

  // What the chat window needs, and the label of the button that goes with it.
  const BRAIN_PROMPTS = {
    "brain:sign_in": {
      text: "سجّل الدخول في نافذة المحادثة التي فُتحت. تتابع المهمة تلقائيًا فور دخولك.",
      button: "سجّلت الدخول",
    },
    "brain:sign_in_optional": {
      text: "سجّل الدخول في نافذة المحادثة التي فُتحت، وتتابع المهمة تلقائيًا فور دخولك. يمكنك المتابعة دون تسجيل، لكن المحادثة قد تتوقف بعد بضع رسائل.",
      button: "متابعة دون تسجيل الدخول",
    },
    "brain:challenge": {
      text: "يطلب موقع المحادثة التحقق من أنك إنسان. أكمل التحقق في نافذة المحادثة، وتتابع المهمة تلقائيًا بعده.",
      button: "أكملت التحقق",
    },
    "brain:usage_limit": {
      text: "لا تجيب المحادثة الآن، وغالبًا بلغت حد الرسائل المجانية. انتظر حتى تقبل رسائل جديدة ثم تابع.",
      button: "متابعة",
    },
  };

  let snapshot = null;
  let config = null;
  let formInitialised = false;
  let refreshTimer = null;
  let toastTimer = null;
  let lastApprovalId = null;
  let lastPromptId = null;
  let lastTimelineKey = "";
  let lastShotsKey = "";

  function esc(value) {
    return String(value == null ? "" : value)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  function fmtTime(iso) {
    if (!iso) return "";
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return "";
    return d.toLocaleTimeString("en-GB", { hour12: false });
  }

  function toast(message, isError) {
    const el = $("toast");
    el.textContent = message;
    el.className = "toast" + (isError ? " error" : "");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => el.classList.add("hidden"), 4200);
  }

  async function api(path, method, body) {
    const opts = { method: method || "GET", headers: {} };
    if (body !== undefined) {
      opts.headers["Content-Type"] = "application/json";
      opts.body = JSON.stringify(body);
    }
    const res = await fetch(path, opts);
    let data = null;
    try {
      data = await res.json();
    } catch (e) {
      data = null;
    }
    if (!res.ok) {
      const msg = (data && data.error) || "HTTP " + res.status;
      throw new Error(msg);
    }
    return data;
  }

  // ---------------------------------------------------------------------
  // Config / form
  // ---------------------------------------------------------------------

  function initForm() {
    if (formInitialised || !config) return;
    formInitialised = true;
    const p = config.provider || {};
    const o = config.options || {};
    $("providerSelect").value = p.kind || "chat";
    $("baseUrlInput").value = p.base_url || "";
    $("modelInput").value = p.model || "";
    fillChatSites(config.chat_sites || [], p.chat_url || "");
    $("approvalModeSelect").value = o.approval_mode || "automatic";
    $("pubBudgetInput").value = o.publication_budget != null ? o.publication_budget : 1;
    $("maxActionsInput").value = o.max_actions != null ? o.max_actions : 300;
    $("maxCyclesInput").value = o.max_cycles != null ? o.max_cycles : 80;
    $("allowOutsideInput").checked = !!o.allow_outside_workspace;
    $("autoTerminalInput").checked = !!o.auto_approve_terminal;
    $("mockInput").checked = !!config.mock;
    $("headlessInput").checked = !!(config.browser && config.browser.headless);
    $("workspaceHint").textContent = "مساحة العمل: " + (config.workspace || "");
    if (p.has_api_key) {
      $("apiKeyInput").placeholder = "مفتاح محفوظ في إعدادات الخادم (اتركه فارغًا للإبقاء عليه)";
    }
    toggleProviderFields();
  }

  function fillChatSites(sites, current) {
    const select = $("chatSiteSelect");
    select.textContent = "";
    sites.concat([{ name: "موقع آخر", url: "" }]).forEach((site) => {
      const option = document.createElement("option");
      option.value = site.url;
      option.textContent = site.name;
      select.appendChild(option);
    });
    const known = sites.some((site) => site.url === current);
    select.value = known ? current : "";
    $("chatUrlInput").value = known ? "" : current;
    toggleChatUrl();
  }

  function toggleChatUrl() {
    $("chatUrlField").classList.toggle("hidden", $("chatSiteSelect").value !== "");
  }

  function toggleProviderFields() {
    const kind = $("providerSelect").value;
    $("httpFields").classList.toggle("hidden", kind !== "http");
    $("chatFields").classList.toggle("hidden", kind !== "chat");
  }

  function collectTaskBody() {
    const provider = $("providerSelect").value;
    const body = {
      goal: $("goalInput").value.trim(),
      provider: provider,
      approval_mode: $("approvalModeSelect").value,
      publication_budget: Number($("pubBudgetInput").value) || 0,
      max_actions: Number($("maxActionsInput").value) || 300,
      max_cycles: Number($("maxCyclesInput").value) || 80,
      allow_outside_workspace: $("allowOutsideInput").checked,
      auto_approve_terminal: $("autoTerminalInput").checked,
      mock: $("mockInput").checked,
      headless: $("headlessInput").checked,
    };
    const url = $("urlInput").value.trim();
    if (url) body.url = url;
    if (provider === "http") {
      body.base_url = $("baseUrlInput").value.trim();
      body.model = $("modelInput").value.trim();
      const key = $("apiKeyInput").value.trim();
      if (key) body.api_key = key;
    }
    if (provider === "chat") {
      body.chat_url = $("chatSiteSelect").value || $("chatUrlInput").value.trim();
    }
    return body;
  }

  // ---------------------------------------------------------------------
  // Actions
  // ---------------------------------------------------------------------

  async function startTask() {
    const body = collectTaskBody();
    $("formError").textContent = "";
    if (!body.goal) {
      $("formError").textContent = "اكتب هدف المهمة أولًا.";
      return;
    }
    const btn = $("startBtn");
    btn.disabled = true;
    btn.textContent = "جارٍ البدء...";
    try {
      const data = await api("/api/tasks", "POST", body);
      if (data.engine) {
        snapshot = data.engine;
        render();
      }
      $("apiKeyInput").value = "";
      toast("بدأت المهمة.");
    } catch (e) {
      $("formError").textContent = e.message;
      toast(e.message, true);
      if (snapshot) render();
    } finally {
      btn.textContent = "ابدأ المهمة";
      if (snapshot) renderFormState(snapshot);
    }
  }

  async function stopTask() {
    try {
      await api("/api/tasks/stop", "POST", {});
      toast("تم إرسال طلب الإيقاف.");
    } catch (e) {
      toast(e.message, true);
    }
  }

  async function sendControl(action) {
    try {
      await api("/api/control/" + action, "POST", {});
      scheduleRefresh(60);
    } catch (e) {
      toast(e.message, true);
    }
  }

  async function sendIntervention() {
    const kind = $("interveneKind").value;
    const text = $("interveneText").value.trim();
    if (kind === "instruction" || kind === "correction" || kind === "answer") {
      if (!text) {
        toast("اكتب نص التدخل أولًا.", true);
        return;
      }
    }
    try {
      await api("/api/intervene", "POST", { kind: kind, text: text });
      $("interveneText").value = "";
      toast("تم إرسال التدخل — سيُطبَّق في بداية الدورة التالية.");
    } catch (e) {
      toast(e.message, true);
    }
  }

  async function resolveApproval(approved) {
    const pending = snapshot && snapshot.pending_approval;
    if (!pending) return;
    $("approvalError").textContent = "";
    try {
      await api("/api/approvals", "POST", {
        id: pending.id,
        approved: approved,
        note: $("approvalNote").value.trim(),
        nonce: snapshot.turn_nonce || null,
      });
      $("approvalNote").value = "";
      lastApprovalId = null;
      scheduleRefresh(60);
    } catch (e) {
      $("approvalError").textContent = e.message;
    }
  }

  async function sendPromptAnswer() {
    const pending = snapshot && snapshot.pending_prompt;
    if (!pending) return;
    $("promptError").textContent = "";
    try {
      await api("/api/prompts", "POST", {
        id: pending.id,
        answer: $("promptAnswer").value,
        nonce: snapshot.turn_nonce || null,
      });
      $("promptAnswer").value = "";
      lastPromptId = null;
      scheduleRefresh(60);
    } catch (e) {
      $("promptError").textContent = e.message;
    }
  }

  // ---------------------------------------------------------------------
  // Rendering
  // ---------------------------------------------------------------------

  function scheduleRefresh(delay) {
    clearTimeout(refreshTimer);
    refreshTimer = setTimeout(refreshState, delay == null ? 140 : delay);
  }

  async function refreshState() {
    try {
      const data = await api("/api/state");
      if (data.config) config = data.config;
      initForm();
      snapshot = data.engine || null;
      render();
    } catch (e) {
      // The connection pill reflects SSE state; ignore transient fetch errors.
    }
  }

  function setConn(on) {
    const el = $("connPill");
    el.textContent = on ? "متصل مباشرة" : "غير متصل";
    el.className = "pill conn " + (on ? "on" : "off");
  }

  function render() {
    renderFormState(snapshot);
    renderStatus(snapshot);
    renderApproval(snapshot);
    renderPrompt(snapshot);
    renderResult(snapshot);
    renderWorld(snapshot);
    renderTimeline(snapshot);
    renderScreenshots(snapshot);
  }

  function isActive(s) {
    return !!s && !["idle", "completed", "failed", "stopped"].includes(s.phase);
  }

  function renderFormState(s) {
    const active = isActive(s);
    $("startBtn").disabled = active;
    $("stopBtn").disabled = !active;
    document.querySelectorAll("[data-control]").forEach((b) => {
      b.disabled = !active;
    });
    $("interveneBtn").disabled = !active;
    if (!active) {
      $("approvalCard").classList.add("hidden");
      $("promptCard").classList.add("hidden");
    }
  }

  function renderStatus(s) {
    const phase = s ? s.phase : "idle";
    const pill = $("phasePill");
    pill.textContent = PHASE_LABELS[phase] || phase;
    pill.className = "pill phase " + phase;
    $("cyclePill").textContent = "الدورة " + (s ? s.cycle || 0 : 0);
    $("brainPill").textContent = "الدماغ: " + (s && s.brain_name ? s.brain_name : "—");
  }

  function renderApproval(s) {
    const card = $("approvalCard");
    const pending = s && s.phase === "waiting_for_approval" ? s.pending_approval : null;
    if (!pending) {
      card.classList.add("hidden");
      lastApprovalId = null;
      return;
    }
    card.classList.remove("hidden");
    if (lastApprovalId !== pending.id) {
      lastApprovalId = pending.id;
      $("approvalNote").value = "";
      $("approvalError").textContent = "";
    }
    $("approvalCycle").textContent = "الدورة " + pending.cycle;
    $("approvalReason").textContent = pending.reason;
    $("approvalPurpose").textContent = pending.purpose ? "الغرض: " + pending.purpose : "";
    $("approvalAction").textContent = JSON.stringify(pending.action, null, 2);
  }

  function renderPrompt(s) {
    const card = $("promptCard");
    const pending = s && s.phase === "waiting_for_user" ? s.pending_prompt : null;
    if (!pending) {
      card.classList.add("hidden");
      lastPromptId = null;
      return;
    }
    card.classList.remove("hidden");
    if (lastPromptId !== pending.id) {
      lastPromptId = pending.id;
      $("promptAnswer").value = "";
      $("promptError").textContent = "";
    }
    $("promptReason").textContent = REASON_LABELS[pending.reason] || pending.reason || "سؤال";
    const brain = BRAIN_PROMPTS[pending.reason];
    $("promptMessage").textContent = brain ? brain.text : pending.message;
    $("promptAnswerField").classList.toggle("hidden", !!brain);
    $("promptSendBtn").textContent = brain ? brain.button : "إرسال الرد";
  }

  function renderResult(s) {
    const card = $("resultCard");
    if (!s || (!s.completion && !s.final_message && !s.error && !isTerminal(s.phase))) {
      card.classList.add("hidden");
      return;
    }
    card.classList.remove("hidden");
    const comp = s.completion;
    const pill = $("completionPill");
    if (comp) {
      pill.textContent = COMPLETION_LABELS[comp.status] || comp.status;
      pill.className =
        "pill " +
        (comp.status === "verified_complete" ? "ok" : comp.status === "blocked" ? "bad" : "warn");
    } else {
      pill.textContent = PHASE_LABELS[s.phase] || s.phase;
      pill.className = "pill " + (s.phase === "completed" ? "ok" : "dim");
    }
    const parts = [];
    if (s.final_message) {
      parts.push('<div class="result-message">' + esc(s.final_message) + "</div>");
    }
    if (s.error) {
      parts.push('<div class="result-error">' + esc(s.error) + "</div>");
    }
    if (comp) {
      parts.push('<div class="item-desc">' + esc(comp.summary || "") + "</div>");
      const kv = [];
      if (comp.unsatisfied_requirements && comp.unsatisfied_requirements.length) {
        kv.push(["متطلبات غير مستوفاة", comp.unsatisfied_requirements.join("؛ ")]);
      }
      if (comp.claimed_only && comp.claimed_only.length) {
        kv.push(["متطلبات بكلام النموذج فقط", comp.claimed_only.join("؛ ")]);
      }
      if (comp.missing_deliverables && comp.missing_deliverables.length) {
        kv.push(["مخرجات ناقصة", comp.missing_deliverables.join("؛ ")]);
      }
      if (comp.open_blockers && comp.open_blockers.length) {
        kv.push(["عوائق مفتوحة", comp.open_blockers.join("؛ ")]);
      }
      if (comp.limitations && comp.limitations.length) {
        kv.push(["قيود", comp.limitations.join("؛ ")]);
      }
      if (comp.evidence_ids && comp.evidence_ids.length) {
        kv.push(["عدد الأدلة", String(comp.evidence_ids.length)]);
      }
      if (kv.length) {
        parts.push(
          '<dl class="kv">' +
            kv.map((p) => "<dt>" + esc(p[0]) + "</dt><dd>" + esc(p[1]) + "</dd>").join("") +
            "</dl>"
        );
      }
    }
    $("resultBody").innerHTML = parts.join("");
  }

  function isTerminal(phase) {
    return ["completed", "failed", "stopped"].includes(phase);
  }

  function badge(text, cls) {
    return '<span class="pill badge ' + (cls || "dim") + '">' + esc(text) + "</span>";
  }

  function renderWorld(s) {
    const w = s && s.world;
    if (!w) {
      $("specBox").className = "empty";
      $("specBox").textContent = "لم يبدأ التحليل بعد.";
      ["requirementsList", "deliverablesList", "planList", "factsList", "blockersList", "evidenceList", "artifactsList", "tabsList"].forEach(
        (id) => ($(id).innerHTML = "")
      );
      $("subgoalHint").textContent = "";
      return;
    }
    const spec = w.spec || {};

    // Spec overview
    const chips = [];
    if (spec.constraints && spec.constraints.length) chips.push("قيود: " + spec.constraints.length);
    if (spec.preferences && spec.preferences.length) chips.push("تفضيلات: " + spec.preferences.length);
    if (spec.prohibited_actions && spec.prohibited_actions.length) chips.push("ممنوعات: " + spec.prohibited_actions.length);
    if (spec.assumptions && spec.assumptions.length) chips.push("افتراضات: " + spec.assumptions.length);
    if (spec.unknowns && spec.unknowns.length) chips.push("مجهولات: " + spec.unknowns.length);
    const extra = [];
    (spec.constraints || []).forEach((c) => extra.push("قيد: " + c.description));
    (spec.preferences || []).forEach((p) => extra.push("تفضيل: " + p));
    (spec.prohibited_actions || []).forEach((p) => extra.push("ممنوع: " + p));
    (spec.assumptions || []).forEach((a) => extra.push("افتراض: " + (a.statement || a)));
    $("specBox").className = "";
    $("specBox").innerHTML =
      '<div class="spec-objective">' + esc(spec.objective || w.goal || "") + "</div>" +
      (spec.intent_summary ? '<div class="spec-summary">' + esc(spec.intent_summary) + "</div>" : "") +
      (chips.length ? '<div class="chips">' + chips.map((c) => badge(c, "dim")).join("") + "</div>" : "") +
      (extra.length ? '<div class="item-meta">' + extra.map(esc).join(" · ") + "</div>" : "");

    const active = (w.plan && w.plan.steps || []).find((x) => x.id === w.current_subgoal) ||
      (w.plan && w.plan.steps || []).find((x) => x.status === "in_progress");
    $("subgoalHint").textContent = active ? "التركيز الحالي: " + active.title : "";

    // Requirements
    const reqs = [].concat(spec.explicit_requirements || [], spec.implicit_requirements || []).filter((r) => !r.removed);
    $("requirementsList").innerHTML = reqs.length
      ? reqs
          .map(
            (r) =>
              '<li><div class="item-main"><div class="item-desc">' +
              esc(r.description) +
              '</div><div class="item-meta">' +
              esc(r.id) +
              (r.explicit ? " · صريح" : " · ضمني") +
              (r.evidence_ids && r.evidence_ids.length ? " · أدلة: " + r.evidence_ids.length : "") +
              "</div></div>" +
              (r.satisfied ? badge("مستوفى", "ok") : badge("مفتوح", "dim")) +
              "</li>"
          )
          .join("")
      : '<li class="empty">لا توجد متطلبات مسجّلة.</li>';

    // Deliverables
    const dels = spec.deliverables || [];
    $("deliverablesList").innerHTML = dels.length
      ? dels
          .map(
            (d) =>
              '<li><div class="item-main"><div class="item-desc">' +
              esc(d.description) +
              '</div><div class="item-meta">' +
              esc(d.id) +
              (d.kind ? " · " + esc(d.kind) : "") +
              (d.artifact_id ? " · ملف مرتبط" : "") +
              "</div></div>" +
              (d.completed ? badge("مكتمل", "ok") : badge("ناقص", "dim")) +
              "</li>"
          )
          .join("")
      : '<li class="empty">لا توجد مخرجات محددة.</li>';

    // Plan
    const steps = (w.plan && w.plan.steps) || [];
    $("planList").innerHTML = steps.length
      ? steps
          .map(
            (st, i) =>
              '<li class="' +
              esc(st.status) +
              '"><div class="step-num">' +
              (i + 1) +
              '</div><div class="item-main"><div class="item-desc">' +
              esc(st.title) +
              (st.description ? '</div><div class="item-meta">' + esc(st.description) : "") +
              (st.attempts ? " · محاولات: " + st.attempts : "") +
              '</div></div><div class="item-main" style="flex:0 0 auto;text-align:left">' +
              badge(STEP_LABELS[st.status] || st.status, st.status === "completed" ? "ok" : st.status === "failed" || st.status === "blocked" ? "bad" : st.status === "in_progress" ? "info" : "dim") +
              "</div></li>"
          )
          .join("")
      : '<li class="empty">لا توجد خطة بعد.</li>';

    // Facts
    const facts = (w.knowledge && w.knowledge.facts) || [];
    $("factsList").innerHTML = facts.length
      ? facts
          .map(
            (f) =>
              '<li class="' +
              esc(f.status) +
              '"><div class="item-main"><div class="item-desc">' +
              esc(f.statement) +
              '</div><div class="item-meta">' +
              esc(f.source || "مصدر غير محدد") +
              (f.evidence_id ? " · دليل: " + esc(f.evidence_id) : "") +
              "</div></div>" +
              badge(FACT_LABELS[f.status] || f.status, f.status === "confirmed" ? "ok" : f.status === "conflicting" ? "bad" : "dim") +
              "</li>"
          )
          .join("")
      : '<li class="empty">لم تُسجَّل حقائق بعد.</li>';

    // Blockers
    const blockers = w.blockers || [];
    $("blockersList").innerHTML = blockers.length
      ? blockers
          .slice()
          .reverse()
          .map(
            (b) =>
              '<li class="' +
              (b.resolved ? "resolved" : "open") +
              '"><div class="item-main"><div class="item-desc">' +
              esc(b.description) +
              '</div><div class="item-meta">' +
              esc(BLOCKER_LABELS[b.kind] || b.kind) +
              (b.requires_user ? " · يتطلب المستخدم" : "") +
              (b.tab_id ? " · تبويب: " + esc(b.tab_id) : "") +
              "</div></div>" +
              (b.resolved ? badge("محلول", "ok") : badge("مفتوح", "bad")) +
              "</li>"
          )
          .join("")
      : '<li class="empty">لا توجد عوائق.</li>';

    // Evidence
    const evidence = (w.knowledge && w.knowledge.evidence) || [];
    $("evidenceList").innerHTML = evidence.length
      ? evidence
          .slice(-25)
          .reverse()
          .map(
            (ev) =>
              '<li><div class="item-main"><div class="item-desc">' +
              esc(ev.description) +
              '</div><div class="item-meta">' +
              esc(ev.source) +
              " · " +
              esc(fmtTime(ev.observed_at)) +
              "</div></div>" +
              (ev.verified ? badge("موثّق", "ok") : badge("غير موثّق", "dim")) +
              "</li>"
          )
          .join("")
      : '<li class="empty">لا توجد أدلة بعد.</li>';

    // Artifacts
    const artifacts = w.artifacts || [];
    const files = (w.environment && w.environment.files) || [];
    const artHtml = artifacts.map((a) => {
      const rel = String(a.path || "").startsWith("/")
        ? a.path
        : a.path;
      return (
        '<li><div class="item-main"><div class="item-desc"><a href="/api/files?path=' +
        encodeURIComponent(rel) +
        '" target="_blank" rel="noopener">' +
        esc(a.name) +
        '</a></div><div class="item-meta">' +
        esc(a.kind) +
        " · " +
        esc(a.bytes) +
        " بايت · " +
        esc(rel) +
        "</div></div>" +
        badge("مخرج", "ok") +
        "</li>"
      );
    });
    files.forEach((f) => {
      artHtml.push(
        '<li><div class="item-main"><div class="item-desc"><a href="/api/files?path=' +
          encodeURIComponent(f) +
          '" target="_blank" rel="noopener">' +
          esc(f) +
          "</a></div></div>" +
          badge("ملف في مساحة العمل", "dim") +
          "</li>"
      );
    });
    $("artifactsList").innerHTML = artHtml.length ? artHtml.join("") : '<li class="empty">لا توجد مخرجات بعد.</li>';

    // Tabs
    const tabs = (w.permissions && w.permissions.tabs) || [];
    $("tabsList").innerHTML = tabs.length
      ? tabs
          .map(
            (t) =>
              '<li><div class="item-main"><div class="item-desc">' +
              esc(t.name || t.tab_id) +
              '</div><div class="item-meta" dir="ltr" style="text-align:right">' +
              esc((t.origins || []).join(", ")) +
              "</div></div>" +
              (t.is_brain_tab ? badge("تبويب الدماغ", "info") : t.authorized ? badge("مصرّح", "ok") : badge("غير مصرّح", "bad")) +
              "</li>"
          )
          .join("")
      : '<li class="empty">لا توجد تبويبات مسجّلة.</li>';
  }

  function renderTimeline(s) {
    const timeline = (s && s.timeline) || [];
    $("timelineCount").textContent = timeline.length ? timeline.length + " حدثًا" : "";
    const last = timeline.length ? timeline[timeline.length - 1] : null;
    const key = timeline.length + ":" + (last ? last.id : "");
    if (key === lastTimelineKey) return;
    lastTimelineKey = key;
    const box = $("timeline");
    if (!timeline.length) {
      box.innerHTML = '<div class="empty">ستظهر هنا خطوات التحليل والتنفيذ والتحقق لحظة بلحظة.</div>';
      return;
    }
    const items = timeline.slice(-220).reverse();
    box.innerHTML = items
      .map(
        (ev) =>
          '<div class="tl-item kind-' +
          esc(ev.kind) +
          '"><div class="tl-head"><span class="tl-title">' +
          esc(ev.title) +
          '</span><span class="tl-meta">#' +
          esc(ev.cycle) +
          " · " +
          esc(fmtTime(ev.at)) +
          '</span></div><div class="tl-detail">' +
          esc(ev.detail) +
          "</div></div>"
      )
      .join("");
  }

  function renderScreenshots(s) {
    const shots = (s && s.screenshots) || [];
    const key = shots.join("|");
    if (key === lastShotsKey) return;
    lastShotsKey = key;
    const box = $("shotsBox");
    if (!shots.length) {
      box.innerHTML = '<div class="empty">لا توجد لقطات شاشة بعد (تظهر عند استخدام Chrome الحقيقي).</div>';
      return;
    }
    box.innerHTML = shots
      .slice()
      .reverse()
      .map((rel) => {
        const name = String(rel).split("/").pop();
        return (
          '<a class="shot" href="/api/screenshots/' +
          encodeURIComponent(name) +
          '" target="_blank" rel="noopener"><img loading="lazy" src="/api/screenshots/' +
          encodeURIComponent(name) +
          '" alt="' +
          esc(name) +
          '" /><span>' +
          esc(name) +
          "</span></a>"
        );
      })
      .join("");
  }

  // ---------------------------------------------------------------------
  // Wiring
  // ---------------------------------------------------------------------

  function wire() {
    $("startBtn").addEventListener("click", startTask);
    $("stopBtn").addEventListener("click", stopTask);
    $("providerSelect").addEventListener("change", toggleProviderFields);
    $("chatSiteSelect").addEventListener("change", toggleChatUrl);
    $("interveneBtn").addEventListener("click", sendIntervention);
    $("approveBtn").addEventListener("click", () => resolveApproval(true));
    $("denyBtn").addEventListener("click", () => resolveApproval(false));
    $("promptSendBtn").addEventListener("click", sendPromptAnswer);
    document.querySelectorAll("[data-control]").forEach((btn) => {
      btn.addEventListener("click", () => sendControl(btn.getAttribute("data-control")));
    });
    $("goalInput").addEventListener("keydown", (e) => {
      if ((e.ctrlKey || e.metaKey) && e.key === "Enter") startTask();
    });

    const es = new EventSource("/api/events");
    es.onopen = () => setConn(true);
    es.onerror = () => setConn(false);
    es.onmessage = (msg) => {
      let evt;
      try {
        evt = JSON.parse(msg.data);
      } catch (e) {
        return;
      }
      if (evt.kind === "engine") {
        const d = evt.data || {};
        if (d.engine) {
          snapshot = d.engine;
          render();
        } else {
          scheduleRefresh();
        }
      } else {
        scheduleRefresh();
      }
    };
  }

  document.addEventListener("DOMContentLoaded", () => {
    wire();
    refreshState();
  });
})();
