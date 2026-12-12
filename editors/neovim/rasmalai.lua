vim.filetype.add({
    extension = {
        rnx = "rasmalai",
    },
    filename = {
        ["Project.config"] = "rasmalai",
        ["Project.deplock"] = "rasmalai",
    },
})

local ok_devicons, devicons = pcall(require, "nvim-web-devicons")
if ok_devicons then
    local source_icon = { icon = "\u{f15b}", color = "#a277ff", cterm_color = "141", name = "Rasmalai" }
    local config_icon = { icon = "\u{e615}", color = "#ffca85", cterm_color = "214", name = "RasmalaiConfig" }
    local lock_icon = { icon = "\u{e672}", color = "#BBBBBB", cterm_color = "250", name = "RasmalaiLock" }
    if devicons.has_loaded and devicons.has_loaded() then
        devicons.set_icon({
            rnx = source_icon,
            ["Project.config"] = config_icon,
            ["Project.deplock"] = lock_icon,
        })
    else
        devicons.setup({
            override_by_extension = { rnx = source_icon },
            override_by_filename = {
                ["Project.config"] = config_icon,
                ["Project.deplock"] = lock_icon,
            },
        })
    end
    if devicons.set_icon_by_filetype then
        devicons.set_icon_by_filetype({ rasmalai = "rnx" })
    end
end

vim.api.nvim_create_autocmd("FileType", {
    pattern = "rasmalai",
    callback = function()
        vim.lsp.start({
            name = "rasmalai",
            cmd = { "rnx", "lsp" },
            root_dir = vim.fs.root(0, { "Project.config", ".git" }),
        })
    end,
})
