import React from "react";
import ReactDOM from "react-dom/client";
import { createWebDesktopApi } from "../shared/web-adapter";
import { WebApp } from "./WebApp";
import "./base.css";

// Components read the server through `window.api`, so it must exist before the
// first render.
window.api = createWebDesktopApi();

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <WebApp />
  </React.StrictMode>,
);
