((initial, initialView) => {
    "use strict";
    const values = new Map(Object.entries(initial));
    const parameters = new Map();
    const messages = new Map();
    const send = message => window.ipc.postMessage(JSON.stringify(message));
    const script = document.createElement("script");
    let renderView;
    function invalid() {
        send({type: "invalid"});
    }
    async function present(view) {
        await renderView(view);
    }
    function subscribe(map, key, listener) {
        if (typeof listener !== "function") throw new TypeError("Expected a callback");
        if (!map.has(key)) {
            map.set(key, new Set());
            if (map === messages) send({type: "subscribe", key, enabled: true});
        }
        const listeners = map.get(key);
        listeners.add(listener);
        return () => {
            if (listeners.delete(listener) && listeners.size === 0) {
                map.delete(key);
                if (map === messages) send({type: "subscribe", key, enabled: false});
            }
        };
    }
    function notify(map, key, value) {
        for (const callback of map.get(key) || []) {
            try { callback(value); } catch (error) { console.error(error); }
        }
    }
    Object.defineProperty(window, "pact", {value: Object.freeze({
        getParameter: key => values.get(key),
        openAutomation: key => send({type: "automate", key}),
        beginEdit: key => send({type: "begin", key}),
        setParameter(key, value) {
            if (!values.has(key) || !Number.isFinite(value)) throw new TypeError("Invalid parameter");
            values.set(key, value);
            send({type: "set", key, value});
        },
        endEdit: key => send({type: "end", key}),
        onParameterChange: (key, callback) => subscribe(parameters, key, callback),
        onMessage: (key, callback) => subscribe(messages, key, callback),
        onAgentView(callback) {
            if (document.currentScript !== script || renderView || typeof callback !== "function") {
                throw new TypeError("Register one Agent View renderer in agent-view.js");
            }
            renderView = callback;
        },
        closeAgentView: () => send({type: "closeview"}),
        invokeTool: (name, args = {}) => send({type: "tool", name, args})
    })});
    Object.defineProperty(window, "__pactUpdate", {value: ({params, telemetry, presentation}) => {
        for (const [key, value] of Object.entries(params)) {
            values.set(key, value);
            notify(parameters, key, value);
        }
        for (const [key, data] of Object.entries(telemetry)) notify(messages, key, data);
        if (presentation) present(presentation.view).catch(invalid);
    }});
    window.addEventListener("keydown", event => {
        if (event.key === "Escape") send({type: "cancel"});
    }, true);
    window.addEventListener("blur", () => send({type: "cancel"}));
    window.addEventListener("DOMContentLoaded", () => {
        script.src = "./agent-view.js";
        script.onerror = invalid;
        script.onload = () => {
            present(initialView).then(() => send({type: "ready"}), invalid);
        };
        document.head.appendChild(script);
    }, {once: true});
})
