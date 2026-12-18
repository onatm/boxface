import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter, Route, Routes } from "react-router";

import { Layout } from "./Layout";
import { Access } from "./pages/Access";
import { Environments } from "./pages/Environments";
import { Host } from "./pages/Host";
import { Images } from "./pages/Images";
import { Overview } from "./pages/Overview";
import { Profile, Profiles } from "./pages/Profiles";
import { Secrets } from "./pages/Secrets";
import { Template } from "./pages/Template";

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <BrowserRouter>
        <Routes>
          <Route element={<Layout />}>
            <Route index element={<Overview />} />
            <Route path="environments" element={<Environments />} />
            <Route path="template" element={<Template />} />
            <Route path="secrets" element={<Secrets />} />
            <Route path="images" element={<Images />} />
            <Route path="profiles" element={<Profiles />} />
            <Route path="profiles/:name" element={<Profile />} />
            <Route path="access" element={<Access />} />
            <Route path="host" element={<Host />} />
            <Route path="*" element={<p className="muted">Nothing is here.</p>} />
          </Route>
        </Routes>
      </BrowserRouter>
    </StrictMode>,
  );
}
