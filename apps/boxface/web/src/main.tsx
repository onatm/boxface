import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter, Navigate, Route, Routes } from "react-router";

import { Layout } from "./Layout";
import { Access } from "./pages/Access";
import { Secrets } from "./pages/Secrets";

const root = document.getElementById("root");
if (root) {
  createRoot(root).render(
    <StrictMode>
      <BrowserRouter>
        <Routes>
          <Route element={<Layout />}>
            <Route index element={<Navigate to="/secrets" replace />} />
            <Route path="secrets" element={<Secrets />} />
            <Route path="access" element={<Access />} />
            <Route path="*" element={<p className="empty">Nothing is here.</p>} />
          </Route>
        </Routes>
      </BrowserRouter>
    </StrictMode>,
  );
}
