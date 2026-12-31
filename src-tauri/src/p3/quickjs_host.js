// 自定义音源脚本的 QuickJS 宿主兼容层（无 DOM / 无 WebView）。
// 与 Electron 版 runtime-preload.js 对齐：提供 lx、Buffer、同步 crypto/buffer/zlib
// 以及最小计时器 / UTF-8 / Base64 环境。真实工作由 Rust 的 quickjs_host.rs 提供。
(function () {
  'use strict';

  var HOST = globalThis.__host;
  var REQUEST_HANDLER = null;
  var INITED = false;
  var ALERT_SENT = false;

  // ---- 文本 / Base64 / 计时器：QuickJS 默认没有浏览器全局 ----
  var B64 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
  var B64_LOOKUP = (function () {
    var table = new Int16Array(128);
    for (var i = 0; i < 128; i++) { table[i] = -1; }
    for (var j = 0; j < B64.length; j++) { table[B64.charCodeAt(j)] = j; }
    return table;
  })();

  function bytesToBinary(bytes) {
    var out = '';
    for (var i = 0; i < bytes.length; i += 8192) {
      out += String.fromCharCode.apply(null, bytes.subarray(i, i + 8192));
    }
    return out;
  }

  function binaryToBytes(binary) {
    var out = new Uint8Array(binary.length);
    for (var i = 0; i < binary.length; i++) { out[i] = binary.charCodeAt(i) & 255; }
    return out;
  }

  function b64encodeBytes(bytes) {
    var out = '';
    for (var i = 0; i < bytes.length; i += 3) {
      var a = bytes[i];
      var b = i + 1 < bytes.length ? bytes[i + 1] : 0;
      var c = i + 2 < bytes.length ? bytes[i + 2] : 0;
      var triple = (a << 16) | (b << 8) | c;
      out += B64.charAt((triple >> 18) & 63);
      out += B64.charAt((triple >> 12) & 63);
      out += i + 1 < bytes.length ? B64.charAt((triple >> 6) & 63) : '=';
      out += i + 2 < bytes.length ? B64.charAt(triple & 63) : '=';
    }
    return out;
  }

  function b64decodeBytes(text) {
    var input = String(text).replace(/[\t\n\f\r ]/g, '');
    var out = [];
    var acc = 0;
    var bits = 0;
    for (var i = 0; i < input.length; i++) {
      var code = input.charCodeAt(i);
      if (code === 61) { break; }
      var value = code < 128 ? B64_LOOKUP[code] : -1;
      if (value < 0) { throw new TypeError('Invalid character'); }
      acc = (acc << 6) | value;
      bits += 6;
      if (bits >= 8) { bits -= 8; out.push((acc >> bits) & 255); }
    }
    return Uint8Array.from(out);
  }

  function base64Decode(text) { return b64decodeBytes(String(text)); }
  function base64Encode(bytes) { return b64encodeBytes(bytes); }

  globalThis.btoa = function (input) {
    return b64encodeBytes(binaryToBytes(String(input)));
  };
  globalThis.atob = function (input) {
    return bytesToBinary(b64decodeBytes(String(input)));
  };

  function utf8Encode(text) {
    return base64Decode(HOST.utf8ToBase64(String(text)));
  }

  function TextEncoder() {}
  TextEncoder.prototype.encoding = 'utf-8';
  TextEncoder.prototype.encode = function (text) { return utf8Encode(text); };
  globalThis.TextEncoder = TextEncoder;

  function TextDecoder(label, options) {
    var name = label === undefined ? 'utf-8' : String(label).trim().toLowerCase();
    if (name !== 'utf-8' && name !== 'utf8' && name !== 'unicode-1-1-utf-8') {
      throw new RangeError('The encoding label provided is not supported: ' + name);
    }
    this.encoding = 'utf-8';
    this.fatal = !!(options && options.fatal);
    this.ignoreBOM = !!(options && options.ignoreBOM);
  }
  TextDecoder.prototype.decode = function (input) {
    if (input === undefined) { return ''; }
    var bytes;
    if (input instanceof ArrayBuffer) {
      bytes = new Uint8Array(input);
    } else if (ArrayBuffer.isView(input)) {
      bytes = new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
    } else {
      throw new TypeError('The provided value is not of type ArrayBuffer or ArrayBufferView');
    }
    var text = HOST.utf8FromBase64(base64Encode(bytes));
    if (text.charCodeAt(0) === 0xFEFF && !this.ignoreBOM) { text = text.slice(1); }
    return text;
  };
  globalThis.TextDecoder = TextDecoder;

  function utf8Decode(bytes) {
    return new TextDecoder('utf-8', { fatal: false }).decode(bytes);
  }

  var TIMERS = Object.create(null);
  var timerSeq = 1;

  function scheduleTimer(fn, delay, repeat, args) {
    if (typeof fn !== 'function' && typeof fn !== 'string') {
      throw new TypeError('Callback must be a function');
    }
    var ms = Number(delay);
    if (!isFinite(ms) || ms < 0) { ms = 0; }
    ms = Math.floor(ms);
    if (ms < 1) { ms = 1; }
    if (ms > 2147483647) { ms = 2147483647; }
    var id = timerSeq++;
    TIMERS[id] = { fn: fn, args: args, delay: ms, repeat: repeat, due: HOST.now() + ms };
    return id;
  }

  globalThis.setTimeout = function (fn, delay) {
    return scheduleTimer(fn, delay, false, Array.prototype.slice.call(arguments, 2));
  };
  globalThis.setInterval = function (fn, delay) {
    return scheduleTimer(fn, delay, true, Array.prototype.slice.call(arguments, 2));
  };
  function clearTimer(id) { delete TIMERS[id]; }
  globalThis.clearTimeout = clearTimer;
  globalThis.clearInterval = clearTimer;
  globalThis.queueMicrotask = function (callback) {
    Promise.resolve().then(function () { callback(); });
  };

  if (typeof globalThis.console === 'undefined') {
    var noop = function () {};
    globalThis.console = {
      log: noop, info: noop, warn: noop, error: noop, debug: noop,
      trace: noop, dir: noop, time: noop, timeEnd: noop, assert: noop
    };
  }
  if (typeof globalThis.performance === 'undefined') {
    globalThis.performance = { now: function () { return HOST.now(); } };
  }
  globalThis.window = globalThis;
  globalThis.self = globalThis;

  function reportFatal(error) {
    // 与 Electron preload 的 reportInitError 一致：初始化完成后不再向宿主上报。
    if (INITED) { return; }
    var message = String((error && (error.stack || error.message)) || error || 'INIT_FAILED')
      .replace(/^Uncaught\s+(?:Error:\s*)?/, '')
      .slice(0, 1024);
    try { HOST.reportError(message); } catch (_) {}
  }

  function runTimers() {
    var ran = 0;
    var now = HOST.now();
    while (ran < 512) {
      var nextId = null;
      var next = null;
      for (var id in TIMERS) {
        var timer = TIMERS[id];
        if (!timer || timer.due > now) { continue; }
        if (next === null || timer.due < next.due ||
            (timer.due === next.due && Number(id) < Number(nextId))) {
          next = timer;
          nextId = id;
        }
      }
      if (next === null) { break; }
      if (next.repeat) {
        next.due = now + next.delay;
      } else {
        delete TIMERS[nextId];
      }
      try {
        if (typeof next.fn === 'function') {
          next.fn.apply(null, next.args || []);
        } else {
          (0, eval)(String(next.fn));
        }
      } catch (error) {
        reportFatal(error);
      }
      ran++;
      now = HOST.now();
    }
    var wait = -1;
    now = HOST.now();
    for (var key in TIMERS) {
      var item = TIMERS[key];
      var left = item.due - now;
      if (left < 0) { left = 0; }
      if (wait < 0 || left < wait) { wait = left; }
    }
    if (wait === 0) { wait = 1; }
    return JSON.stringify([ran, wait]);
  }

  // ---- Buffer 兼容层（与 Electron/Tauri 旧宿主页逐行同语义） ----
  function hexDecode(text) {
    var clean = String(text).replace(/[^0-9a-fA-F]/g, '');
    var out = new Uint8Array(clean.length >> 1);
    for (var i = 0; i < out.length; i++) { out[i] = parseInt(clean.substr(i * 2, 2), 16); }
    return out;
  }
  function stringToBytes(text, encoding) {
    var name = String(encoding || 'utf8').toLowerCase();
    if (name === 'base64') { return base64Decode(text); }
    if (name === 'hex') { return hexDecode(text); }
    if (name === 'binary' || name === 'latin1' || name === 'ascii') {
      var out = new Uint8Array(String(text).length);
      for (var i = 0; i < text.length; i++) { out[i] = text.charCodeAt(i) & 255; }
      return out;
    }
    return utf8Encode(text);
  }
  function bytesToString(bytes, encoding) {
    var name = String(encoding || 'utf8').toLowerCase();
    if (name === 'base64') { return base64Encode(bytes); }
    if (name === 'hex') {
      var out = '';
      for (var i = 0; i < bytes.length; i++) {
        out += (bytes[i] < 16 ? '0' : '') + bytes[i].toString(16);
      }
      return out;
    }
    if (name === 'binary' || name === 'latin1' || name === 'ascii') { return bytesToBinary(bytes); }
    return utf8Decode(bytes);
  }
  function Buffer(input, encoding) {
    var out;
    if (typeof input === 'number') { out = new Uint8Array(input); }
    else if (typeof input === 'string') { out = stringToBytes(input, encoding); }
    else if (input instanceof ArrayBuffer) { out = new Uint8Array(input.slice(0)); }
    else if (ArrayBuffer.isView(input)) {
      out = new Uint8Array(input.buffer.slice(input.byteOffset, input.byteOffset + input.byteLength));
    } else if (Array.isArray(input)) { out = Uint8Array.from(input); }
    else { out = new Uint8Array(0); }
    Object.setPrototypeOf(out, Buffer.prototype);
    return out;
  }
  Buffer.prototype = Object.create(Uint8Array.prototype);
  Buffer.prototype.constructor = Buffer;
  Buffer.prototype.toString = function (encoding, start, end) {
    return bytesToString(this.subarray(start || 0, end === undefined ? this.length : end), encoding);
  };
  Buffer.from = function (input, encoding) { return Buffer(input, encoding); };
  Buffer.alloc = function (size) { return Buffer(Number(size) || 0); };
  Buffer.isBuffer = function (value) {
    return value instanceof Uint8Array && Object.getPrototypeOf(value) === Buffer.prototype;
  };
  Buffer.concat = function (list) {
    var total = 0;
    for (var i = 0; i < list.length; i++) { total += list[i].length; }
    var out = Buffer(total);
    var offset = 0;
    for (var j = 0; j < list.length; j++) { out.set(list[j], offset); offset += list[j].length; }
    return out;
  };

  // ---- 同步宿主操作 ----
  function decodeResult(result) {
    if (!result || typeof result !== 'object') { return result; }
    if (result.k === 'buf') { return Buffer(base64Decode(result.v)); }
    return result.v;
  }
  function hostOperation(method, operation, args, fallback) {
    var raw = HOST[method](operation, JSON.stringify(args));
    var result = JSON.parse(raw);
    if (!result || !result.ok) {
      throw new Error((result && result.error) || fallback);
    }
    return decodeResult(result.result);
  }
  function syncCrypto(operation, args) {
    return hostOperation('crypto', operation, args, 'CRYPTO_FAILED');
  }
  function syncBuffer(operation, args) {
    return hostOperation('buffer', operation, args, 'BUFFER_FAILED');
  }

  // ---- lx 脚本 API ----
  var httpSeq = 0;
  var HTTP_CALLBACKS = Object.create(null);

  var lx = {
    version: '2.0.0',
    env: 'desktop',
    EVENT_NAMES: Object.freeze({ request: 'request', inited: 'inited', updateAlert: 'updateAlert' }),
    currentScriptInfo: null,
    request: function (url, options, callback) {
      var opts = options && typeof options === 'object' ? options : {};
      var cb = typeof callback === 'function' ? callback : (typeof options === 'function' ? options : function () {});
      var urlText = '';
      if (typeof url === 'string') {
        urlText = url;
      } else {
        try {
          var encodedUrl = JSON.stringify(url);
          if (typeof encodedUrl === 'string') { urlText = JSON.parse(encodedUrl); }
        } catch (_) {}
      }
      var requestId = httpSeq++;
      HTTP_CALLBACKS[requestId] = cb;
      try {
        HOST.httpStart(requestId, urlText, JSON.stringify(opts));
      } catch (error) {
        delete HTTP_CALLBACKS[requestId];
        throw error;
      }
      return function () {};
    },
    on: function (name, handler) {
      if (name !== 'request' || typeof handler !== 'function') {
        return Promise.reject(new Error('The event is not supported: ' + name));
      }
      REQUEST_HANDLER = handler;
      return Promise.resolve();
    },
    send: function (name, data) {
      if (name === 'inited') {
        if (INITED) { return Promise.reject(new Error('Script is inited')); }
        INITED = true;
        return new Promise(function (resolve, reject) {
          var result;
          try { result = JSON.parse(HOST.inited(JSON.stringify({ data: data }))); }
          catch (error) { reject(error); return; }
          if (result && result.ok) { resolve(); } else { reject(new Error((result && result.error) || 'INIT_FAILED')); }
        });
      }
      if (name === 'updateAlert') {
        if (ALERT_SENT) { return Promise.reject(new Error('The update alert can only be called once.')); }
        ALERT_SENT = true;
        return new Promise(function (resolve, reject) {
          var result;
          try { result = JSON.parse(HOST.updateAlert(JSON.stringify({ data: data }))); }
          catch (error) { reject(error); return; }
          if (result && result.ok) { resolve(); } else { reject(new Error((result && result.error) || 'UPDATE_ALERT_FAILED')); }
        });
      }
      return Promise.reject(new Error('The event is not supported: ' + name));
    },
    utils: {
      crypto: {
        md5: function (value) { return syncCrypto('md5', [value]); },
        aesEncrypt: function (buffer, mode, key, iv) { return syncCrypto('aesEncrypt', [buffer, mode, key, iv]); },
        rsaEncrypt: function (buffer, key) { return syncCrypto('rsaEncrypt', [buffer, key]); },
        randomBytes: function (size) { return syncCrypto('randomBytes', [size]); }
      },
      buffer: {
        from: function () { return syncBuffer('from', Array.prototype.slice.call(arguments)); },
        bufToString: function (buffer, format) { return syncBuffer('bufToString', [buffer, format]); }
      },
      zlib: {
        inflate: function (data) {
          return new Promise(function (resolve, reject) {
            var result;
            try { result = JSON.parse(HOST.zlib('inflate', JSON.stringify([data]))); }
            catch (error) { reject(error); return; }
            if (result && result.ok) { resolve(decodeResult(result.result)); }
            else { reject(new Error((result && result.error) || 'ZLIB_FAILED')); }
          });
        },
        deflate: function (data) {
          return new Promise(function (resolve, reject) {
            var result;
            try { result = JSON.parse(HOST.zlib('deflate', JSON.stringify([data]))); }
            catch (error) { reject(error); return; }
            if (result && result.ok) { resolve(decodeResult(result.result)); }
            else { reject(new Error((result && result.error) || 'ZLIB_FAILED')); }
          });
        }
      }
    }
  };
  globalThis.lx = lx;
  globalThis.Buffer = Buffer;

  // ---- Rust -> JS 的入口 ----
  function dispatchRequest(requestKey, data) {
    if (typeof data === 'string') { data = JSON.parse(data); }
    // Rust 侧把请求包成 { request_key, data } 交给桥；按洛雪协议，request 回调收到的应当是
    // 事件本身 { source, action, info }（旧 WebView 宿主在 poll 里先取 payload.data 再 dispatch）。
    if (data && typeof data === 'object' && data.request_key && data.data && typeof data.data === 'object') {
      data = data.data;
    }
    function reply(payload) {
      try {
        HOST.action(JSON.stringify({
          request_key: requestKey,
          result: payload.result,
          error: payload.error
        }));
      } catch (error) {
        reportFatal(error);
      }
    }
    if (!REQUEST_HANDLER) { reply({ error: 'Request event is not defined' }); return; }
    Promise.resolve().then(function () {
      return REQUEST_HANDLER(data);
    }).then(
      function (value) { reply({ result: value }); },
      function (error) {
        reply({ error: String((error && error.message) || error).slice(0, 1024) });
      }
    );
  }

  function deliverHttp(requestId, ok, payloadJson) {
    var callback = HTTP_CALLBACKS[requestId];
    delete HTTP_CALLBACKS[requestId];
    if (!callback) { return; }
    var data = JSON.parse(payloadJson);
    try {
      if (ok) {
        callback(null, data.response, data.body);
      } else {
        callback(new Error(String((data && data.error) || 'HTTP_FAILED')), null, null);
      }
    } catch (error) {
      reportFatal(error);
    }
  }

  globalThis.__mineradio_set_script_info = function (json) {
    lx.currentScriptInfo = JSON.parse(json);
  };
  globalThis.__mineradio_run_timers = runTimers;
  globalThis.__mineradio_deliver_http = deliverHttp;
  globalThis.__mineradio_dispatch_request = dispatchRequest;
  // 宿主桥只在兼容层闭包里使用；不要让音源脚本看到或改写它。
  delete globalThis.__host;
})();
