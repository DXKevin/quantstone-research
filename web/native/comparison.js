"use strict";
(() => {
  // web/native/shared/experiment.ts
  function experimentSummary(e) {
    return e?.parameter_summary?.map((p) => `${p.label}\uFF1A${p.display}`).join(" \xB7 ") || "";
  }
  function reportName(job) {
    return job.experiment?.name || job.artifact?.project?.name || job.report_metadata?.name || job.id || "\u56DE\u6D4B\u62A5\u544A";
  }

  // web/native/comparison.ts
  var el = (id) => document.getElementById(id);
  var node = (tag, text) => {
    const n = document.createElement(tag);
    n.textContent = text;
    return n;
  };
  var selected = new Set(new URLSearchParams(location.search).getAll("run"));
  var hidden = /* @__PURE__ */ new Set();
  var jobs = [];
  var result = null;
  var generation = 0;
  var hover = -1;
  var palette = ["#315ed0", "#d45c57", "#16917c", "#9360bf", "#c58a2d", "#467e99"];
  var color = (i) => palette[i % palette.length];
  var fmt = (n, percent = true) => n == null ? "\u2014" : percent ? (n * 100).toFixed(2) + "%" : n.toFixed(2);
  async function api(path, body) {
    const r = await fetch(
      path,
      body === void 0 ? {} : {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(body)
      }
    );
    const data = await r.json();
    if (!r.ok) throw Error(data.error || data.detail || `\u8BF7\u6C42\u5931\u8D25 (${r.status})`);
    return data;
  }
  function message(text, error = false) {
    el("message").textContent = text;
    el("message").hidden = !text;
    el("message").classList.toggle("error", error);
  }
  function changed() {
    generation++;
    result = null;
    el("result").hidden = true;
    el("comparison-tooltip").hidden = true;
    el("compare").disabled = selected.size < 2;
    el("selected-count").textContent = `\u5DF2\u9009 ${selected.size} \u4EFD`;
    message("\u9009\u62E9\u81F3\u5C11\u4E24\u4EFD\u62A5\u544A\u548C\u7EDF\u4E00\u57FA\u51C6\uFF0C\u70B9\u51FB\u201C\u5F00\u59CB\u5BF9\u6BD4\u201D\u3002");
  }
  function choices() {
    const query = el("search").value.toLowerCase();
    const root = el("reports");
    root.replaceChildren();
    for (const j of jobs) {
      const name = reportName(j);
      if (![name, j.id, j.parameters.start, j.parameters.end].join(" ").toLowerCase().includes(query))
        continue;
      const label = node("label", "");
      label.className = "report-choice";
      const input = document.createElement("input");
      input.type = "checkbox";
      input.checked = selected.has(j.id);
      input.setAttribute("aria-label", `${name} ${j.id.slice(0, 8)}`);
      input.onchange = () => {
        if (input.checked) selected.add(j.id);
        else selected.delete(j.id);
        changed();
      };
      const text = node("span", "");
      text.append(
        node("strong", name),
        node("small", experimentSummary(j.experiment)),
        node("small", j.experiment?.notes || ""),
        node("small", `${j.parameters.start} \u2014 ${j.parameters.end}`),
        node(
          "small",
          `${j.id.slice(0, 8)} \xB7 ${new Date(j.created_at * 1e3).toLocaleString("zh-CN")}`
        )
      );
      label.append(input, text);
      root.append(label);
    }
    if (!root.children.length) root.append(node("p", "\u6CA1\u6709\u5339\u914D\u7684\u5DF2\u5B8C\u6210\u62A5\u544A"));
  }
  function render() {
    if (!result) return;
    el("result").hidden = false;
    message("");
    el("period").textContent = `${result.start} \u2014 ${result.end} \xB7 ${result.trading_days} \u4E2A\u4EA4\u6613\u65E5 \xB7 \u57FA\u51C6 ${result.benchmark}`;
    const columns = [
      ["\u7D2F\u8BA1\u6536\u76CA", "total_return", true],
      ["\u5E74\u5316\u6536\u76CA", "annualized_return", true],
      ["\u6700\u5927\u56DE\u64A4", "max_drawdown", true],
      ["\u590F\u666E", "sharpe", false],
      ["\u6CE2\u52A8\u7387", "annualized_volatility", true],
      ["Alpha", "alpha", true],
      ["Beta", "beta", false],
      ["\u4FE1\u606F\u6BD4\u7387", "information_ratio", false]
    ];
    const table = node("table", ""), head = node("tr", "");
    head.append(node("th", "\u56DE\u6D4B\u62A5\u544A"));
    for (const [name] of columns) head.append(node("th", name));
    table.append(head);
    const legend = el("legend");
    legend.replaceChildren();
    result.series.forEach((s, i) => {
      const row = node("tr", ""), label = node("td", ""), a = node("a", s.name + " \xB7 " + s.id.slice(0, 8));
      a.href = "/runs/" + s.id;
      a.style.color = color(i);
      label.append(a);
      const description = node("small", [experimentSummary(s.experiment), s.experiment?.notes].filter(Boolean).join(" \xB7 "));
      description.style.display = "block";
      description.style.whiteSpace = "normal";
      label.append(description);
      row.append(label);
      for (const [, key, percent] of columns) row.append(node("td", fmt(s.metrics[key], percent)));
      table.append(row);
      const button = node("button", s.name + " \xB7 " + s.id.slice(0, 8));
      button.style.color = color(i);
      button.setAttribute("aria-pressed", String(!hidden.has(s.id)));
      button.onclick = () => {
        if (hidden.has(s.id)) hidden.delete(s.id);
        else hidden.add(s.id);
        button.setAttribute("aria-pressed", String(!hidden.has(s.id)));
        draw();
      };
      legend.append(button);
    });
    el("metrics").replaceChildren(table);
    requestAnimationFrame(draw);
  }
  function chart(id, field) {
    if (!result) return;
    const canvas = el(id), w = canvas.clientWidth, h = canvas.clientHeight, dpr = devicePixelRatio || 1;
    canvas.width = w * dpr;
    canvas.height = h * dpr;
    const c = canvas.getContext("2d");
    c.scale(dpr, dpr);
    const lines = result.series.filter((s) => !hidden.has(s.id)).map((s) => ({
      name: s.name,
      color: color(result.series.indexOf(s)),
      values: s.curve.map((p) => p[field])
    }));
    if (field === "return")
      lines.push({
        name: result.benchmark,
        color: "#7e8b9e",
        values: result.benchmark_curve.map((p) => p.return)
      });
    let low = 0, high = 0;
    for (const l of lines)
      for (const v of l.values) {
        low = Math.min(low, v);
        high = Math.max(high, v);
      }
    if (high === low) high = low + 0.01;
    const left = 76, right = w - 18, top = 12, bottom = h - 30;
    const x = (i) => left + i / Math.max(1, result.dates.length - 1) * (right - left), y = (v) => bottom - (v - low) / (high - low) * (bottom - top);
    c.font = "11px sans-serif";
    c.lineWidth = 1;
    for (let i = 0; i <= 4; i++) {
      const v = low + (high - low) * i / 4, yy = y(v);
      c.strokeStyle = "#d9e2ef";
      c.beginPath();
      c.moveTo(left, yy);
      c.lineTo(right, yy);
      c.stroke();
      c.fillStyle = "#71829a";
      c.textAlign = "right";
      c.fillText(fmt(v), left - 8, yy + 4);
    }
    const indices = new Set(
      Array.from({ length: 5 }, (_, i) => Math.round((result.dates.length - 1) * i / 4))
    );
    for (const i of indices) {
      c.strokeStyle = "#e1e7f0";
      c.beginPath();
      c.moveTo(x(i), top);
      c.lineTo(x(i), bottom);
      c.stroke();
      c.textAlign = i === 0 ? "left" : i === result.dates.length - 1 ? "right" : "center";
      c.fillStyle = "#71829a";
      c.fillText(result.dates[i], x(i), h - 9);
    }
    for (const l of lines) {
      c.strokeStyle = l.color;
      c.lineWidth = 1.6;
      c.beginPath();
      l.values.forEach((v, i) => {
        if (i) c.lineTo(x(i), y(v));
        else c.moveTo(x(i), y(v));
      });
      c.stroke();
    }
    if (hover >= 0) {
      c.strokeStyle = "#6a7fa2";
      c.lineWidth = 1;
      c.setLineDash([3, 3]);
      c.beginPath();
      c.moveTo(x(hover), top);
      c.lineTo(x(hover), bottom);
      c.stroke();
      c.setLineDash([]);
    }
  }
  function draw() {
    chart("curve", el("mode").value);
    chart("drawdown", "drawdown");
  }
  for (const id of ["curve", "drawdown"]) {
    const canvas = el(id);
    new ResizeObserver(draw).observe(canvas);
    canvas.onmousemove = (e) => {
      if (!result) return;
      hover = Math.max(
        0,
        Math.min(
          result.dates.length - 1,
          Math.round(
            (e.offsetX - 76) / Math.max(1, canvas.clientWidth - 94) * (result.dates.length - 1)
          )
        )
      );
      draw();
      const field = id === "drawdown" ? "drawdown" : el("mode").value;
      const tip = el("comparison-tooltip");
      tip.replaceChildren(node("strong", result.dates[hover]));
      result.series.forEach((s, i) => {
        if (hidden.has(s.id)) return;
        const row = node("div", "");
        row.style.color = color(i);
        row.append(
          node("span", s.name + " \xB7 " + s.id.slice(0, 8)),
          node("strong", fmt(s.curve[hover][field]))
        );
        tip.append(row);
      });
      if (field === "return") {
        const row = node("div", "");
        row.append(
          node("span", result.benchmark),
          node("strong", fmt(result.benchmark_curve[hover].return))
        );
        tip.append(row);
      }
      tip.hidden = false;
      tip.style.left = Math.max(8, Math.min(e.clientX + 15, innerWidth - tip.offsetWidth - 8)) + "px";
      tip.style.top = Math.max(8, Math.min(e.clientY + 15, innerHeight - tip.offsetHeight - 8)) + "px";
    };
    canvas.onmouseleave = () => {
      hover = -1;
      el("comparison-tooltip").hidden = true;
      draw();
    };
  }
  el("mode").onchange = () => {
    el("chart-title").textContent = el("mode").selectedOptions[0].text;
    draw();
  };
  el("search").oninput = choices;
  el("benchmark").oninput = changed;
  el("compare").onclick = async () => {
    const version = ++generation;
    result = null;
    el("result").hidden = true;
    message("\u6B63\u5728\u8BFB\u53D6\u62A5\u544A\u4E0E\u57FA\u51C6\u884C\u60C5\uFF0C\u8BA1\u7B97\u5171\u540C\u533A\u95F4\u6307\u6807\u2026");
    el("compare").disabled = true;
    try {
      const benchmark = el("benchmark").value.trim().toUpperCase();
      const data = await api("/api/native/comparison", {
        runs: [...selected],
        benchmark
      });
      if (version !== generation) return;
      result = data;
      hidden.clear();
      hover = -1;
      const q = new URLSearchParams();
      for (const id of selected) q.append("run", id);
      q.set("benchmark", benchmark);
      history.replaceState(null, "", "/compare?" + q);
      render();
    } catch (e) {
      if (version === generation) message(e.message, true);
    } finally {
      if (version === generation) el("compare").disabled = selected.size < 2;
    }
  };
  (async () => {
    try {
      let offset = 0;
      while (true) {
        const data = await api(
          "/api/native/runs?offset=" + offset + "&limit=100"
        );
        jobs.push(...data.items.filter((j) => j.status === "completed" && j.kind === "backtest"));
        offset += data.items.length;
        if (!data.items.length || offset >= data.total) break;
      }
      for (const id of selected) if (!jobs.some((j) => j.id === id)) selected.delete(id);
      el("benchmark").value = new URLSearchParams(location.search).get("benchmark") || "000300.SH";
      choices();
      changed();
    } catch (e) {
      el("reports").textContent = "\u62A5\u544A\u5217\u8868\u52A0\u8F7D\u5931\u8D25";
      message(e.message, true);
    }
  })();
})();
