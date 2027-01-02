'use strict';

/**
 * 内联事件委托分发器 —— 去掉 CSP `script-src 'unsafe-inline'` 的配套件。
 *
 * 背景：`index.html` 与各模块模板字符串里原有 300+ 个 `onclick="..."` 这类内联事件
 * 属性。内联属性受 CSP `script-src` 管制，没有 `'unsafe-inline'` 就会被 WebView2
 * 整体静默丢弃（界面点不动）。改造方式：
 *   1. `onclick="X"` 全部改写成 `data-on-click="X"`（scripts/check-inline-actions.mjs 做的转换）；
 *   2. 本文件在 document 上按事件类型装**委托监听**，解析属性值里那段迷你脚本并执行。
 *
 * 属性值支持的表达式子集（覆盖历史全部 339 种写法，多了会红
 * `scripts/check-inline-actions.mjs`，缺了也会红）：
 *   - 语句序列 `a();b()`；`if (cond) stmt|{...}`；顶层 `return;`（no-op 提前结束）；
 *   - 调用：全局函数 `fn(args)`、方法链 `document.getElementById('x').classList.toggle('open')`；
 *   - 实参：字符串/数字/布尔/null 字面量、`{ key: value }` 对象字面量、
 *     `event`、`this`、`this.value`、`this.getAttribute('x')`；
 *   - 比较 `===` / `!==`、逻辑或 `||`；
 *   - 赋值：`this.style.opacity = 0.18` 这类属性路径赋值。
 * 不支持的东西一律解析失败 → console.error + 该次点击 no-op（原来那种写法本来也
 * 跑不了）。**刻意不支持 eval / new Function / window 下任意写**：分发器自身不能
 * 成为绕过 CSP 的后门。
 *
 * 语义对齐说明（与原内联属性的差异）：
 *   - 委托监听装在 document 冒泡段，处理顺序仍是 target → 根，与属性在冒泡段触发一致；
 *   - 处理器里调 `event.stopPropagation()` 会同时终止向上遍历（原先它挡住的就是
 *     祖先属性处理器）；`event.stopImmediatePropagation()` 同样视为终止遍历；
 *   - 原生 `error` 事件不冒泡：监听装在捕获段，只处理目标元素自身的 `data-on-error`；
 *   - 元素上用 `addEventListener`/`.onclick=` 注册的监听不受影响（那两种本来就不受
 *     CSP 管制），它们若先于 document 段调了 stopPropagation，委托处理会被跳过 ——
 *     与原先「祖先属性处理器收不到已停止冒泡的事件」行为一致。
 */
(function installInlineActions() {
  var ATTRS = {
    click: 'data-on-click',
    input: 'data-on-input',
    change: 'data-on-change',
    keydown: 'data-on-keydown',
    mousemove: 'data-on-mousemove',
    // onmouseleave 不冒泡，改在 mouseout（冒泡）上委托，用 relatedTarget 做包含性
    // 判断还原 leave 语义：只在指针真正离开属性元素（而非进入其子元素）时触发。
    mouseout: 'data-on-mouseleave',
    error: 'data-on-error'
  };

  // ── 词法分析 ────────────────────────────────────────────────────────────────
  // token: { t: 'num'|'str'|'id'|'punc', v: any }
  function tokenize(src) {
    var tokens = [];
    var i = 0;
    var n = src.length;
    while (i < n) {
      var c = src[i];
      if (c === ' ' || c === '\t' || c === '\r' || c === '\n') { i++; continue; }
      if (c === "'" || c === '"') {
        var out = '';
        var j = i + 1;
        while (j < n && src[j] !== c) {
          if (src[j] === '\\' && j + 1 < n) { out += src[j + 1]; j += 2; }
          else { out += src[j]; j++; }
        }
        if (j >= n) throw new Error('[inline-actions] 字符串未闭合 | ' + src);
        tokens.push({ t: 'str', v: out });
        i = j + 1;
        continue;
      }
      var numMatch = /^[0-9]+(?:\.[0-9]+)?/.exec(src.slice(i));
      if (numMatch) { tokens.push({ t: 'num', v: Number(numMatch[0]) }); i += numMatch[0].length; continue; }
      var idMatch = /^[A-Za-z_$][A-Za-z0-9_$]*/.exec(src.slice(i));
      if (idMatch) { tokens.push({ t: 'id', v: idMatch[0] }); i += idMatch[0].length; continue; }
      var three = src.substr(i, 3);
      if (three === '===') { tokens.push({ t: 'punc', v: '===' }); i += 3; continue; }
      var two = src.substr(i, 2);
      if (two === '!==' || two === '==' || two === '||' || two === '&&') {
        tokens.push({ t: 'punc', v: two });
        i += 2;
        continue;
      }
      if ('(){};,.=:'.indexOf(c) >= 0) { tokens.push({ t: 'punc', v: c }); i++; continue; }
      throw new Error('[inline-actions] 不支持的字符 ' + JSON.stringify(c) + ' | ' + src);
    }
    return tokens;
  }

  // ── 语法分析（递归下降，产出纯数据 AST）────────────────────────────────────
  function parseProgram(src) {
    var tokens = tokenize(src);
    var pos = 0;

    function peek() { return tokens[pos]; }
    function isPunc(v) { var t = tokens[pos]; return !!t && t.t === 'punc' && t.v === v; }
    function isId(v) { var t = tokens[pos]; return !!t && t.t === 'id' && t.v === v; }
    function expectPunc(v) {
      if (!isPunc(v)) {
        throw new Error('[inline-actions] 期望 ' + JSON.stringify(v) + '，实际 '
          + JSON.stringify(peek() && peek().v) + ' | ' + src);
      }
      pos++;
    }

    function parseStatements(stopAtBrace) {
      var stmts = [];
      while (pos < tokens.length) {
        if (isPunc(';')) { pos++; continue; }
        if (stopAtBrace && isPunc('}')) break;
        stmts.push(parseStatement());
        if (pos < tokens.length && isPunc(';')) pos++;
      }
      if (stopAtBrace) {
        if (pos >= tokens.length) throw new Error('[inline-actions] 缺 } | ' + src);
        expectPunc('}');
      }
      return stmts;
    }

    function parseStatement() {
      if (isId('if')) {
        pos++;
        expectPunc('(');
        var cond = parseExpr();
        expectPunc(')');
        var body;
        if (isPunc('{')) {
          pos++;
          body = { k: 'block', stmts: parseStatements(true) };
        } else {
          body = { k: 'block', stmts: [parseStatement()] };
        }
        return { k: 'if', cond: cond, body: body };
      }
      // 顶层 `return;`（唯一历史用例：抑制重排序点击的哨兵）。提前结束本属性处理。
      if (isId('return')) { pos++; return { k: 'return' }; }
      var left = parseExpr();
      if (isPunc('=')) { pos++; return { k: 'assign', target: left, value: parseExpr() }; }
      return { k: 'expr', expr: left };
    }

    function parseExpr() { return parseOr(); }

    function parseOr() {
      var left = parseEquality();
      while (isPunc('||')) { pos++; left = { k: 'or', l: left, r: parseEquality() }; }
      return left;
    }

    function parseEquality() {
      var left = parsePrimary();
      while (isPunc('===') || isPunc('!==')) {
        var op = tokens[pos].v;
        pos++;
        left = { k: 'cmp', op: op, l: left, r: parsePrimary() };
      }
      return left;
    }

    function parsePrimary() {
      var t = peek();
      if (!t) throw new Error('[inline-actions] 表达式意外结束 | ' + src);
      if (t.t === 'num' || t.t === 'str') { pos++; return { k: 'lit', v: t.v }; }
      if (isPunc('(')) { pos++; var e = parseExpr(); expectPunc(')'); return e; }
      if (isPunc('{')) {
        pos++;
        var props = [];
        while (!isPunc('}')) {
          var keyTok = peek();
          if (!keyTok || (keyTok.t !== 'id' && keyTok.t !== 'str')) {
            throw new Error('[inline-actions] 对象字面量键异常 | ' + src);
          }
          pos++;
          expectPunc(':');
          props.push({ key: keyTok.v, value: parseExpr() });
          if (isPunc(',')) pos++;
        }
        pos++;
        return { k: 'obj', props: props };
      }
      if (t.t === 'id') { pos++; return parseTail(t.v); }
      throw new Error('[inline-actions] 不支持的表达式起点 ' + JSON.stringify(t.v) + ' | ' + src);
    }

    // 标识符后缀链：.prop / (args)，可任意交替（this.getAttribute('x')、
    // document.getElementById('x').classList.toggle('open')）。
    function parseTail(name) {
      var node = { k: 'ident', name: name };
      for (;;) {
        if (isPunc('.')) {
          pos++;
          var prop = peek();
          if (!prop || prop.t !== 'id') throw new Error('[inline-actions] 缺属性名 | ' + src);
          pos++;
          node = { k: 'member', obj: node, prop: prop.v };
        } else if (isPunc('(')) {
          pos++;
          var args = [];
          while (!isPunc(')')) {
            args.push(parseExpr());
            if (isPunc(',')) pos++;
          }
          pos++;
          node = { k: 'call', callee: node, args: args };
        } else break;
      }
      return node;
    }

    var stmts = parseStatements(false);
    if (pos !== tokens.length) {
      throw new Error('[inline-actions] 末尾多余 token ' + JSON.stringify(tokens[pos].v) + ' | ' + src);
    }
    return { src: src, stmts: stmts };
  }

  // ── 求值 ───────────────────────────────────────────────────────────────────
  var parseCache = new Map();
  var warned = new Set();

  function warnOnce(key) {
    if (warned.has(key)) return;
    warned.add(key);
    console.warn('[inline-actions] ' + key);
  }

  /**
   * 执行一段属性脚本。
   * @param {string} src 属性值（迷你脚本源码）
   * @param {Element} element 属性所在元素（表达式里的 `this`）
   * @param {Event} event 触发事件（表达式里的 `event`）
   * @returns {boolean} 处理过程中是否调了 stopPropagation / stopImmediatePropagation
   */
  function runHandler(src, element, event) {
    var ast = parseCache.get(src);
    if (!ast) {
      try {
        ast = parseProgram(src);
      } catch (err) {
        console.error(err.message);
        return false;
      }
      parseCache.set(src, ast);
    }
    var stopped = false;   // stopPropagation → 终止向上遍历
    var aborted = false;   // 顶层 return → 只结束本属性

    function evalExpr(e) {
      switch (e.k) {
        case 'lit': return e.v;
        case 'obj': {
          var o = {};
          for (var i = 0; i < e.props.length; i++) o[e.props[i].key] = evalExpr(e.props[i].value);
          return o;
        }
        case 'or': return evalExpr(e.l) || evalExpr(e.r);
        case 'cmp': {
          var a = evalExpr(e.l);
          var b = evalExpr(e.r);
          return e.op === '===' ? a === b : a !== b;
        }
        case 'ident': return evalIdent(e.name);
        case 'member': {
          var obj = evalExpr(e.obj);
          return obj == null ? undefined : obj[e.prop];
        }
        case 'call': return evalCall(e);
        default: throw new Error('[inline-actions] 未知节点 ' + e.k + ' | ' + src);
      }
    }

    function evalIdent(name) {
      switch (name) {
        case 'event': return event;
        case 'this': return element;
        case 'document': return document;
        case 'window': return window;
        case 'true': return true;
        case 'false': return false;
        case 'null': return null;
        default:
          // 裸标识符只允许出现在调用位置（evalCall 里解析为全局函数名）。
          throw new Error('[inline-actions] 不支持的标识符 ' + name + ' | ' + src);
      }
    }

    function evalCall(e) {
      var callee = e.callee;
      if (callee.k === 'ident') {
        var fn = window[callee.name];
        if (typeof fn !== 'function') {
          warnOnce('window.' + callee.name + ' 不是函数，已跳过 | ' + src);
          return undefined;
        }
        var args = [];
        for (var i = 0; i < e.args.length; i++) args.push(evalExpr(e.args[i]));
        return fn.apply(null, args);
      }
      if (callee.k === 'member') {
        var isEventStop = callee.obj.k === 'ident' && callee.obj.name === 'event'
          && (callee.prop === 'stopPropagation' || callee.prop === 'stopImmediatePropagation');
        var obj = evalExpr(callee.obj);
        if (obj == null || typeof obj[callee.prop] !== 'function') {
          warnOnce(callee.prop + ' 调用目标不存在，已跳过 | ' + src);
          return undefined;
        }
        var mArgs = [];
        for (var j = 0; j < e.args.length; j++) mArgs.push(evalExpr(e.args[j]));
        var result = obj[callee.prop].apply(obj, mArgs);
        if (isEventStop) stopped = true;
        return result;
      }
      throw new Error('[inline-actions] 不支持的调用形式 | ' + src);
    }

    function runStmts(stmts) {
      for (var i = 0; i < stmts.length; i++) {
        runStmt(stmts[i]);
        if (aborted || stopped) break;
      }
    }

    function runStmt(s) {
      if (s.k === 'expr') { evalExpr(s.expr); return; }
      if (s.k === 'assign') {
        if (s.target.k !== 'member') {
          throw new Error('[inline-actions] 赋值目标只能是属性路径 | ' + src);
        }
        var container = evalExpr(s.target.obj);
        if (container == null) return;
        container[s.target.prop] = evalExpr(s.value);
        return;
      }
      if (s.k === 'if') {
        if (evalExpr(s.cond)) runStmts(s.body.stmts);
        return;
      }
      if (s.k === 'return') { aborted = true; return; }
      if (s.k === 'block') { runStmts(s.stmts); return; }
      throw new Error('[inline-actions] 未知语句 ' + s.k + ' | ' + src);
    }

    try {
      runStmts(ast.stmts);
    } catch (err) {
      console.error('[inline-actions] 执行失败 | ' + src, err);
    }
    return stopped;
  }

  // ── 委托安装 ───────────────────────────────────────────────────────────────
  function dispatch(e) {
    var attrName = ATTRS[e.type];
    if (!attrName) return;
    // error 不冒泡：捕获段拿到 target 即属性所在元素，只处理它自己。
    var onlyTarget = e.type === 'error';
    var isLeave = e.type === 'mouseout';
    var node = e.target;
    while (node && typeof node.getAttribute === 'function') {
      var src = node.getAttribute(attrName);
      if (src && (!isLeave || !node.contains(e.relatedTarget))) {
        var stopped = runHandler(src, node, e);
        if (stopped || onlyTarget) break;
      }
      node = node.parentNode;
    }
  }

  Object.keys(ATTRS).forEach(function (type) {
    // error 装捕获段；其余装冒泡段（与原内联属性的触发时机一致）。
    document.addEventListener(type, dispatch, type === 'error');
  });

  // ── CSP 违规完整上报 ────────────────────────────────────────────────────────
  // Chromium 发给 report-uri 的 JSON 会做隐私截断（URL 以 … 结尾），定位不了内联
  // 漏网；securitypolicyviolation **事件对象**不截断且带行号/列号。这里补一份完整
  // 版，行号拼进 source-file，字段结构兼容服务端 /internal/csp-report 的解析。
  document.addEventListener('securitypolicyviolation', function (e) {
    try {
      var source = String(e.sourceFile || '');
      if (e.lineNumber != null) {
        source += ':' + (e.lineNumber + 1) + ':' + ((e.columnNumber || 0) + 1);
      }
      fetch('/internal/csp-report', {
        method: 'POST',
        headers: { 'content-type': 'application/csp-report' },
        body: JSON.stringify({
          'csp-report': {
            'effective-directive': e.effectiveDirective || e.violatedDirective || 'unknown',
            'blocked-uri': String(e.blockedURI || e.blockedURL || ''),
            'document-uri': String(e.documentURI || ''),
            'source-file': source,
            'script-sample': String(e.sample || '')
          }
        }),
        keepalive: true
      }).catch(function () {});
    } catch (_) { /* 上报失败不能影响页面 */ }
  });

  // 供 scripts/check-inline-actions.mjs 在 Node 里做静态校验用，运行时无其他用途。
  if (typeof window !== 'undefined') {
    window.__mineradioInlineActions = { parse: parseProgram, runHandler: runHandler };
  }
})();
