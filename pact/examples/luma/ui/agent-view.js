"use strict";

document.querySelector("#full").onclick = () => window.pact.closeAgentView();
window.pact.onAgentView(view => {
  document.querySelector("#focus").hidden = !view;
  document.querySelector("h1").textContent = view?.title ?? "";
  document.querySelector("main").classList.toggle("agent", !!view);
  showPanel(view?.controls ?? fullPanel);
});
