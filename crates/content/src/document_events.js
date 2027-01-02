// Each sandboxed realm owns its listeners, tasks and pending promises.
(() => {
    let state = "loading";
    Object.defineProperty(document, "readyState", { get: () => state });
    const report = error => console.log(String(error));
    const dispatchers = new WeakMap();

    function install(target) {
        const listeners = new Map();
        target.addEventListener = (type, callback, options) => {
            if (callback == null) return;
            if (!listeners.has(type)) listeners.set(type, new Map());
            const entries = listeners.get(type);
            if (!entries.has(callback)) entries.set(callback, !!options?.once);
        };
        target.removeEventListener = (type, callback) => listeners.get(type)?.delete(callback);
        dispatchers.set(target, event => {
            event.currentTarget = target;
            const entries = listeners.get(event.type);
            for (const [callback, once] of [...(entries || [])]) {
                if (!entries.has(callback)) continue;
                if (once) entries.delete(callback);
                try {
                    if (typeof callback === "function") callback.call(target, event);
                    else callback.handleEvent(event);
                } catch (error) { report(error); }
            }
            const handler = target["on" + event.type];
            try {
                if (typeof handler === "function" && handler.call(target, event) === false)
                    event.preventDefault();
            } catch (error) { report(error); }
        });
    }

    install(document);
    install(window);
    const elementAt = document.__at;
    delete document.__at;
    function wrap(node) {
        if (!node || dispatchers.has(node)) return node;
        install(node);
        for (const name of ["onclick", "onkeydown", "onkeyup"]) {
            const code = node.getAttribute(name);
            if (code) {
                try { node[name] = new Function("event", code); } catch (error) { report(error); }
            }
        }
        const cssName = key => key.replace(/[A-Z]/g, ch => "-" + ch.toLowerCase());
        const styles = () => (node.getAttribute("style") || "").split(";").map(s => s.trim()).filter(Boolean);
        const setProperty = (name, value) => {
            const lines = styles().filter(line => line.split(":")[0].trim() !== name);
            if (value !== "") lines.push(name + ": " + value);
            node.setAttribute("style", lines.join("; "));
        };
        node.style = new Proxy({setProperty}, {
            get(target, prop) {
                if (prop in target || typeof prop !== "string") return target[prop];
                if (prop === "cssText") return node.getAttribute("style") || "";
                const line = styles().reverse().find(line => line.split(":")[0].trim() === cssName(prop));
                return line ? line.slice(line.indexOf(":") + 1).trim() : "";
            },
            set(_, prop, value) {
                if (prop === "cssText") node.setAttribute("style", value);
                else setProperty(cssName(prop), value);
                return true;
            }
        });
        node.click = () => { click(node.__path, 0, 0); };
        for (const [key, attr] of [["className","class"], ["id","id"], ["value","value"]]) {
            Object.defineProperty(node, key, {
                get: () => node.getAttribute(attr) || "",
                set: value => node.setAttribute(attr, value)
            });
        }
        const classes = () => new Set(node.className.split(/\s+/).filter(Boolean));
        node.classList = {
            contains: name => classes().has(name),
            add(...names) {
                const set = classes();
                names.forEach(name => set.add(name));
                node.className = [...set].join(" ");
            },
            remove(...names) {
                const set = classes();
                names.forEach(name => set.delete(name));
                node.className = [...set].join(" ");
            },
            toggle(name, force) {
                const add = force === undefined ? !this.contains(name) : !!force;
                if (add) this.add(name); else this.remove(name);
                return add;
            }
        };
        return node;
    }
    for (const key of ["getElementById", "querySelector"]) {
        const native = document[key];
        document[key] = arg => wrap(native(arg));
    }
    function fire(type, path, target = path[0], extra = {}) {
        const event = { type, target, ...extra, defaultPrevented: false,
            preventDefault() { this.defaultPrevented = true; },
            stopPropagation() { this.cancelBubble = true; }
        };
        for (const node of path) {
            dispatchers.get(node)(event);
            if (event.cancelBubble) break;
        }
        return event.defaultPrevented;
    }
    let focus = [document, window];
    function click(key, clientX, clientY) {
        const path = [];
        const indices = key.split(".");
        while (indices.length) {
            const node = wrap(elementAt(indices.join(".")));
            if (node) path.push(node);
            indices.pop();
        }
        path.push(document, window);
        focus = path;
        return fire("click", path, path[0], {clientX, clientY, button: 0});
    }
    const timers = new Map(), pending = new Map();
    let next = 1, requests = [], prevented = false;
    const now = Date.now;
    function schedule(callback, delay, args, repeat) {
        const id = next++;
        delay = Math.min(2147483647, Math.max(0, Number(delay) || 0));
        timers.set(id, {callback, due: now() + delay, delay, args, repeat});
        return id;
    }
    window.setTimeout = (fn, delay, ...args) => schedule(fn, delay, args, false);
    window.setInterval = (fn, delay, ...args) => schedule(fn, delay, args, true);
    window.clearTimeout = window.clearInterval = id => { timers.delete(id); };
    window.requestAnimationFrame = fn => setTimeout(() => fn(now()), 16);
    window.cancelAnimationFrame = clearTimeout;
    window.queueMicrotask = fn => { Promise.resolve().then(fn); };
    window.fetch = (url, options = {}) => new Promise((resolve, reject) => {
        if ((options.method || "GET").toUpperCase() !== "GET" || options.body != null ||
            options.headers || options.credentials === "include" || pending.size >= 32)
            throw new TypeError("Only simple GET requests are supported");
        const id = next++;
        requests.push([id, String(url)]);
        pending.set(id, {resolve, reject});
    });
    Object.defineProperty(window, "__rustiumDispatch", { value(event) {
        prevented = false;
        if (event === "Tick") {
            const time = now();
            for (const [id, task] of [...timers]) {
                if (task.due > time || !timers.has(id)) continue;
                if (task.repeat) task.due = time + task.delay;
                else timers.delete(id);
                try { task.callback.apply(window, task.args); } catch (error) { report(error); }
            }
        } else if (event.Click) {
            const [path, x, y] = event.Click;
            prevented = click(path.join("."), x, y);
        } else if (event.Key) {
            const [key, down, shiftKey, repeat] = event.Key;
            fire(down ? "keydown" : "keyup", focus, focus[0], {key, shiftKey, repeat});
        } else if (event.Resize) {
            [window.innerWidth, window.innerHeight] = event.Resize;
            fire("resize", [window]);
        } else if (event.Response) {
            const [id, result] = event.Response;
            const promise = pending.get(id);
            pending.delete(id);
            if (!promise) return;
            if (result.Err !== undefined) promise.reject(new TypeError(result.Err));
            else {
                const [status, body] = result.Ok;
                promise.resolve({status, ok: status >= 200 && status < 300,
                    async text() { return body; }, async json() { return JSON.parse(body); }});
            }
        }
    }});
    Object.defineProperty(window, "__rustiumDrain", { value() {
        let due = Infinity;
        for (const task of timers.values()) due = Math.min(due, task.due);
        const result = JSON.stringify([requests, Math.max(0, due - now()), prevented]);
        requests = [];
        return result;
    }});
    Object.defineProperty(window, "__rustiumAdvanceDocument", { value(next) {
        state = next;
        fire("readystatechange", [document]);
        if (next === "interactive") fire("DOMContentLoaded", [document, window]);
        else fire("load", [window], document);
    }});
})();
