/* ==========================================================================
   MiniAGI Website — Interactivity
   ========================================================================== */

document.addEventListener("DOMContentLoaded", () => {
  setupCopyButtons();
  setupMobileNav();
  setupReveal();
  setupScrollSpy();
});

/* --- Copy install command to clipboard --- */
function setupCopyButtons() {
  const copyBtns = document.querySelectorAll(".copy-btn");

  copyBtns.forEach((btn) => {
    btn.addEventListener("click", () => {
      const card = btn.closest(".install-card");
      const code = card?.querySelector(".install-code")?.textContent?.trim();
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
    toggle.setAttribute("aria-expanded", String(!isOpen));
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
      toggle.setAttribute("aria-expanded", "false");
    });
  });
}

/* --- Reveal-on-scroll (progressive enhancement) --- */
function setupReveal() {
  const targets = document.querySelectorAll(
    ".reveal, .section-header, .feature-card, .terminal-window, .browser-window, .dashboard-copy, .install-card, .install-steps, .about-text, .stat"
  );
  if (!targets.length) return;
  if (window.matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  if (!("IntersectionObserver" in window)) return;

  document.documentElement.classList.add("reveal-init");
  targets.forEach((el) => el.classList.add("reveal"));

  const observer = new IntersectionObserver(
    (entries) => {
      entries.forEach((entry) => {
        if (entry.isIntersecting) {
          entry.target.classList.add("in-view");
          observer.unobserve(entry.target);
        }
      });
    },
    { threshold: 0.12 }
  );
  targets.forEach((el) => observer.observe(el));
}

/* --- Scrollspy: highlight the nav link for the section in view --- */
function setupScrollSpy() {
  if (!("IntersectionObserver" in window)) return;
  const links = document.querySelectorAll('.nav-links a[href^="#"]');
  const sections = [...links]
    .map((a) => document.querySelector(a.getAttribute("href")))
    .filter(Boolean);
  if (!sections.length) return;

  const observer = new IntersectionObserver(
    (entries) => {
      entries.forEach((entry) => {
        if (entry.isIntersecting) {
          links.forEach((a) =>
            a.classList.toggle("active", a.getAttribute("href") === `#${entry.target.id}`)
          );
        }
      });
    },
    { rootMargin: "-40% 0px -55% 0px" }
  );
  sections.forEach((section) => observer.observe(section));
}
