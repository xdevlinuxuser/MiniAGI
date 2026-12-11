/* ==========================================================================
   MiniAGI Website — Interactivity
   ========================================================================== */

document.addEventListener("DOMContentLoaded", () => {
  setupCopyButtons();
  setupMobileNav();
  setupCopyFeedback();
});

/* --- Copy install command to clipboard --- */
function setupCopyButtons() {
  const copyBtns = document.querySelectorAll(".copy-btn");
  const installCodes = document.querySelectorAll(".install-code");

  copyBtns.forEach((btn, index) => {
    btn.addEventListener("click", () => {
      const code = installCodes[index]?.textContent?.trim();
      if (!code) return;

      navigator.clipboard
        .writeText(code)
        .then(() => setCopyFeedback(btn))
        .catch((err) => {
          console.warn("Failed to copy:", err);
          // Fallback for older browsers
          fallbackCopyText(code, btn);
        });
    });
  });
}

function setCopyFeedback(btn) {
  const original = btn.textContent;
  btn.textContent = "Copied!";
  btn.classList.add("copied");

  setTimeout(() => {
    btn.textContent = original;
    btn.classList.remove("copied");
  }, 2000);
}

function fallbackCopyText(text, btn) {
  const ta = document.createElement("textarea");
  ta.value = text;
  ta.setAttribute("readonly", "");
  ta.style.position = "absolute";
  ta.style.left = "-9999px";
  document.body.appendChild(ta);
  ta.select();
  try {
    document.execCommand("copy");
    setCopyFeedback(btn);
  } catch (err) {
    console.warn("Fallback copy failed:", err);
  } finally {
    document.body.removeChild(ta);
  }
}

/* --- Mobile navigation toggle --- */
function setupMobileNav() {
  const toggle = document.querySelector(".nav-toggle");
  const links = document.querySelector(".nav-links");

  if (!toggle || !links) return;

  toggle.addEventListener("click", () => {
    const isOpen = links.style.display === "flex";
    links.style.display = isOpen ? "none" : "flex";
    links.style.flexDirection = "column";
    links.style.position = "absolute";
    links.style.top = "70px";
    links.style.left = "0";
    links.style.right = "0";
    links.style.background = "var(--surface)";
    links.style.borderTop = "1px solid var(--border)";
    links.style.padding = "1rem";
    links.style.gap = "1rem";
  });

  // Close menu when clicking a link
  links.querySelectorAll("a").forEach((a) => {
    a.addEventListener("click", () => {
      links.style.display = "none";
    });
  });
}
