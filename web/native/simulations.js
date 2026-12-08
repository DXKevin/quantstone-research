"use strict";
(() => {
  // web/native/simulations.ts
  var $ = (id) => document.getElementById(id);
  var node = (tag, text = "") => {
    const el = document.createElement(tag);
    el.textContent = text;
    return el;
  };
  var offset = 0;
  var total = 0;
  var version = 0;
  var timer;
  async function api(path, method = "GET") {
    const response = await fetch(path, { method });
    const result = await response.json();
    if (!response.ok) throw Error(result.detail || "\u8BF7\u6C42\u5931\u8D25");
    return result;
  }
  function state(job) {
    if (["running", "starting", "cancelling"].includes(job.status)) return "\u8FD0\u884C\u4E2D";
    if (job.data_readiness?.state === "waiting_data") return "\u7B49\u5F85\u6570\u636E";
    if (job.data_readiness?.state === "check_failed") return "\u6570\u636E\u68C0\u67E5\u5931\u8D25";
    return {
      completed: "\u7B49\u5F85\u8FD0\u884C",
      failed: "\u8FD0\u884C\u5931\u8D25",
      cancelled: "\u5DF2\u53D6\u6D88",
      interrupted: "\u5DF2\u4E2D\u65AD"
    }[job.status] || job.status;
  }
  function spark(box, rows) {
    box.replaceChildren();
    if (!rows.length) {
      box.append(node("small", "\u6682\u65E0\u6536\u76CA\u6570\u636E"));
      return;
    }
    const canvas = node("canvas"), recent = rows.slice(-31), w = 220, h = 58;
    canvas.width = w * devicePixelRatio;
    canvas.height = h * devicePixelRatio;
    canvas.style.width = w + "px";
    canvas.style.height = h + "px";
    const c = canvas.getContext("2d");
    c.scale(devicePixelRatio, devicePixelRatio);
    const curves = ["strategy_return", "benchmark_return"].map(
      (key) => recent.map((r) => r[key] == null ? null : Number(r[key]))
    );
    const values = curves.flat().filter((v) => v !== null && Number.isFinite(v)), lo = Math.min(0, ...values), hi = Math.max(0, ...values), span = hi - lo || 0.01;
    c.strokeStyle = "#dce3ed";
    c.beginPath();
    const zero = h - 4 - (0 - lo) / span * (h - 8);
    c.moveTo(3, zero);
    c.lineTo(w - 3, zero);
    c.stroke();
    const legend = node("div");
    legend.className = "simulation-sparkline-legend";
    curves.forEach((values2, k) => {
      c.strokeStyle = k ? "#789abd" : "#e36970";
      c.lineWidth = 1;
      c.beginPath();
      let started = false;
      values2.forEach((v2, i) => {
        if (v2 === null) {
          started = false;
          return;
        }
        const x = 3 + i / Math.max(1, values2.length - 1) * (w - 6), y = h - 4 - (v2 - lo) / span * (h - 8);
        started ? c.lineTo(x, y) : c.moveTo(x, y);
        started = true;
      });
      c.stroke();
      const v = values2.at(-1), label = node(
        "span",
        `${k ? "\u57FA\u51C6" : "\u7B56\u7565"} ${v == null ? "\u2014" : (v * 100).toFixed(2) + "%"}`
      );
      label.className = k ? "benchmark" : "strategy";
      legend.append(label);
    });
    canvas.setAttribute("role", "img");
    canvas.setAttribute("aria-label", `\u8FD130\u4E2A\u4EA4\u6613\u65E5\u6536\u76CA\uFF0C${legend.textContent}`);
    box.append(canvas, legend);
  }
  function removeButton(job) {
    const remove = node("button");
    remove.className = "row-delete";
    remove.title = "\u5220\u9664\u6A21\u62DF\u76D8";
    remove.setAttribute("aria-label", "\u5220\u9664 " + (job.name || "\u6A21\u62DF\u76D8"));
    remove.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M4 7h16M9 7V4h6v3M6 7l1 14h10l1-14M10 10v8M14 10v8"/></svg>';
    remove.onclick = () => {
      const d = node("dialog");
      d.className = "simulation-dialog";
      d.append(
        node("h3", "\u5220\u9664 " + (job.name || "\u6A21\u62DF\u76D8")),
        node("p", "\u5C06\u5220\u9664\u6B64\u6A21\u62DF\u76D8\u53CA\u5176\u7ED3\u679C\u3002\u539F\u59CB\u56DE\u6D4B\u548C\u7B56\u7565\u4FDD\u7559\u3002")
      );
      const actions = node("div");
      actions.className = "toolbar";
      const cancel = node("button", "\u53D6\u6D88"), ok = node("button", "\u5220\u9664");
      ok.className = "danger";
      cancel.onclick = () => d.remove();
      d.oncancel = () => d.remove();
      ok.onclick = async () => {
        ok.disabled = true;
        try {
          await api("/api/native/simulations/" + job.id, "DELETE");
          d.remove();
          await refresh();
        } catch (e) {
          d.append(node("p", String(e)));
          ok.disabled = false;
        }
      };
      actions.append(cancel, ok);
      d.append(actions);
      document.body.append(d);
      d.showModal();
    };
    return remove;
  }
  async function refresh() {
    if (timer) clearTimeout(timer);
    const current = ++version;
    try {
      const result = await api("/api/native/simulations?limit=20&offset=" + offset);
      if (current !== version) return;
      total = result.total;
      $("notice").hidden = true;
      $("count").textContent = total + " \u4E2A\u6A21\u62DF\u76D8";
      $("page").textContent = `\u7B2C ${Math.floor(offset / 20) + 1} / ${Math.max(1, Math.ceil(total / 20))} \u9875`;
      $("pagination").hidden = total <= 20;
      $("previous").disabled = offset === 0;
      $("next").disabled = offset + 20 >= total;
      const table = node("table");
      table.className = "simulation-table";
      const cols = node("colgroup");
      for (const width of ["22%", "18%", "250px", "9%", "10%", "10%", "10%", "50px"]) {
        const col = node("col");
        col.style.width = width;
        cols.append(col);
      }
      table.append(cols);
      const head = node("thead"), headRow = node("tr");
      for (const text of [
        "\u6A21\u62DF\u76D8",
        "\u6765\u6E90\u7B56\u7565",
        "\u8FD130\u4E2A\u4EA4\u6613\u65E5\u6536\u76CA \xB7 \u7B56\u7565 / \u57FA\u51C6",
        "\u542F\u52A8\u65B9\u5F0F",
        "\u8FD0\u884C\u65B9\u5F0F",
        "\u6570\u636E\u622A\u6B62",
        "\u72B6\u6001",
        ""
      ])
        headRow.append(node("th", text));
      head.append(headRow);
      table.append(head);
      const body = node("tbody"), pending = [];
      for (const job of result.items) {
        const row = node("tr"), name = node("td"), link = node("a", job.name || job.program);
        link.href = "/simulations/" + job.id;
        name.append(link);
        if (job.created_at)
          name.append(
            node(
              "small",
              "\u521B\u5EFA\u4E8E " + new Date(job.created_at * 1e3).toLocaleString("zh-CN", {
                hour12: false
              })
            )
          );
        const sourceCell = node("td"), source = node("a", "\u6765\u6E90\u56DE\u6D4B");
        source.href = "/runs/" + job.source_run;
        sourceCell.append(source);
        const chart = node("td"), box = node("div");
        box.className = "simulation-sparkline";
        box.append(node("small", "\u52A0\u8F7D\u6536\u76CA\u2026"));
        chart.append(box);
        const day = node("td", "\u2014"), status = node("td", state(job));
        status.className = "simulation-state " + job.status;
        const ops = node("td");
        ops.append(removeButton(job));
        row.append(
          name,
          sourceCell,
          chart,
          node("td", job.start_mode === "fresh" ? "\u7A7A\u4ED3\u542F\u52A8" : "\u63A5\u7EED\u56DE\u6D4B"),
          node("td", job.run_mode === "automatic" ? "\u81EA\u52A8 \xB7 " + job.run_time : "\u624B\u5DE5\u8FD0\u884C"),
          day,
          status,
          ops
        );
        body.append(row);
        pending.push({ job, box, date: day, source });
      }
      table.append(body);
      $("accounts").replaceChildren(table);
      if (!result.items.length) {
        const empty = node("div");
        empty.className = "simulation-empty";
        empty.append(
          node("strong", "\u6682\u65E0\u6A21\u62DF\u76D8"),
          node("p", "\u8BF7\u5148\u8FDB\u5165\u4E00\u4EFD\u5DF2\u5B8C\u6210\u7684\u56DE\u6D4B\u62A5\u544A\u521B\u5EFA\u6A21\u62DF\u76D8\u3002")
        );
        $("accounts").append(empty);
      }
      for (let i = 0; i < pending.length; i += 4)
        await Promise.all(
          pending.slice(i, i + 4).map(async (item) => {
            const report = api("/api/native/runs/" + item.job.id + "/report").then((data) => {
              if (current !== version) return;
              item.date.textContent = data.progress?.last_completed_date || "\u5C1A\u672A\u5F00\u59CB";
              spark(item.box, data.summary?.sparkline || []);
            }).catch(() => {
              item.box.replaceChildren(node("small", "\u6682\u65F6\u65E0\u6CD5\u8BFB\u53D6\u66F2\u7EBF"));
            });
            const source = api("/api/native/runs/" + item.job.source_run).then((data) => {
              if (current !== version) return;
              item.source.textContent = data.report_metadata?.name || data.job?.report_metadata?.name || "\u6765\u6E90\u56DE\u6D4B";
            }).catch(() => {
              item.source.replaceWith(node("span", "\u6765\u6E90\u56DE\u6D4B\u5DF2\u5220\u9664"));
            });
            await Promise.all([report, source]);
          })
        );
    } catch (e) {
      $("notice").textContent = String(e);
      $("notice").hidden = false;
    } finally {
      if (current === version)
        timer = setTimeout(
          () => {
            void refresh();
          },
          document.hidden ? 15e3 : 1e4
        );
    }
  }
  $("refresh").onclick = () => {
    void refresh();
  };
  $("previous").onclick = () => {
    offset = Math.max(0, offset - 20);
    void refresh();
  };
  $("next").onclick = () => {
    offset += 20;
    void refresh();
  };
  void refresh();
})();
