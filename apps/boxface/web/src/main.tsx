import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter, Route, Routes } from "react-router";

import { Layout } from "./Layout";
import { Environment } from "./pages/Environment";
import { Environments } from "./pages/Environments";
import { Host } from "./pages/Host";
import { Profile } from "./pages/Profile";
import { Profiles } from "./pages/Profiles";
import { Secrets } from "./pages/Secrets";

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <BrowserRouter>
        <Routes>
          <Route element={<Layout />}>
            <Route index element={<Environments />} />
            <Route path="environments/:name" element={<Environment />} />
            <Route path="profiles" element={<Profiles />} />
            <Route path="profiles/:name" element={<Profile />} />
            <Route path="secrets" element={<Secrets />} />
            <Route path="host" element={<Host />} />
            <Route path="*" element={<p className="muted">Nothing is here.</p>} />
          </Route>
        </Routes>
      </BrowserRouter>
    </StrictMode>,
  );
}
